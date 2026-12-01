//! Protocol version 3 through the host, against a scripted fake Lisp peer: `run-command`
//! (effect classes, undo, nesting, the budget and `cancel`, prompts), `create-buffer`, and
//! the `buffers` and `elements` queries. See docs/design/decisions/protocol-3.md.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use edom_core::{
    error_kind, Editor, Effect, ElementMatch, KeyChord, KeySeq, NodeSpec, Op, Query, TxnSource,
    Value, WireError,
};
use edom_lisp_host::testing::{self, FakePeer, PeerError, Reply, WakeSignal};
use edom_lisp_host::{InvokeOutcome, LispHost, Session, SessionOutcome, MAX_COMMAND_DEPTH};
use edom_protocol::{CoreToLisp, Invoke, LispToCore};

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

/// Handshake, register upcase-word-at-point on `C-c u` (declared reversible), `ready`.
fn boot(peer: &mut FakePeer) {
    peer.handshake().unwrap();
    testing::register_upcase(peer).unwrap();
    peer.ready().unwrap();
}

/// Define `name` with `effect` on `key`. Between `handshake` and `ready`.
fn define(peer: &mut FakePeer, name: &str, effect: Effect, key: &str) {
    peer.define_command(name, effect, "", "tests/protocol3.rs", 1)
        .unwrap()
        .unwrap();
    peer.bind_key("global", key, name).unwrap().unwrap();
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

fn insert(pos: u64, text: &str) -> Vec<Op> {
    vec![Op::Insert {
        pos,
        text: text.to_owned(),
    }]
}

fn kind(reply: Reply) -> String {
    reply.unwrap_err().kind
}

fn cancelled() -> WireError {
    WireError::new(error_kind::CANCELLED, "the command was cancelled")
}

// ----- run-command: native commands ----------------------------------------------------------

// spec: input/commands#R62, lisp/runtime#R37
#[test]
fn a_native_command_run_from_lisp_joins_the_undo_step_of_the_lisp_command() {
    let (tx, rx) = mpsc::channel();
    let (mut session, _wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        peer.ops(Some(invoke.id), 1, insert(2, "c"))
            .unwrap()
            .unwrap();
        let ran = peer.run_command(invoke.id, "newline", Vec::new()).unwrap();
        // With a prefix argument, and naming the buffer.
        let id = peer.fresh_id();
        peer.send(&LispToCore::RunCommand {
            id,
            invoke: Some(invoke.id),
            buffer: Some(1),
            command: "newline".into(),
            args: Vec::new(),
            prefix_arg: Some(2),
            package: None,
            original: false,
        })
        .unwrap();
        let ran_again = peer.reply_to(id).unwrap();
        let rev = peer.query(1, Query::Rev).unwrap();
        peer.ops(Some(invoke.id), 1, insert(6, "d"))
            .unwrap()
            .unwrap();
        tx.send((ran, ran_again, rev)).unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    type_text(&mut session, "ab");
    let steps = session.editor.undo_tree().len();
    let served = session.host().unwrap().requests_served();

    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    assert_eq!(session.editor.text(), "abc\n\n\nd");
    let (ran, ran_again, rev) = rx.recv().unwrap();
    // The answer is the buffer's revision afterwards, whether a prompt is open and the
    // command's value (protocol 26, decision 0184): nil here.
    let Value::Int(rev) = rev.unwrap() else {
        panic!("rev");
    };
    assert_eq!(
        ran_again,
        Ok(Value::List(vec![
            Value::Int(rev),
            Value::Bool(false),
            Value::nil()
        ]))
    );
    assert_eq!(
        ran,
        Ok(Value::List(vec![
            Value::Int(rev - 1),
            Value::Bool(false),
            Value::nil()
        ]))
    );
    // Two batches, two commands and a query.
    assert_eq!(session.host().unwrap().requests_served() - served, 5);

    // Batches of the Lisp command and edits of the commands it ran are one undo step.
    assert_eq!(session.editor.undo_tree().len(), steps + 1);
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "ab");
    assert!(session.editor.redo());
    assert_eq!(session.editor.text(), "abc\n\n\nd");

    drop(session);
    peer.join().unwrap();
}

// spec: input/commands#R10, input/commands#R11
#[test]
fn run_command_and_create_buffer_are_held_to_the_callers_effect_class() {
    let (tx, rx) = mpsc::channel();
    let (mut session, _wake, peer) = start(LONG, move |mut peer| {
        peer.handshake().unwrap();
        define(&mut peer, "peek", Effect::Pure, "C-c p");
        define(&mut peer, "move", Effect::Local, "C-c m");
        // Outside any invoke a buffer can be made: an init file may.
        let at_boot = peer.create_buffer(None, "boot", "", false).unwrap();
        peer.ready().unwrap();

        let peek = peer.next_invoke().unwrap();
        let replies = vec![
            // forward-char is local, newline reversible, save-buffer external.
            peer.run_command(peek.id, "forward-char", Vec::new())
                .unwrap(),
            peer.create_buffer(Some(peek.id), "out", "", false).unwrap(),
            peer.run_command(peek.id, "no-such-command", Vec::new())
                .unwrap(),
            peer.run_command(peek.id + 1000, "forward-char", Vec::new())
                .unwrap(),
            peer.create_buffer(Some(peek.id + 1000), "out", "", false)
                .unwrap(),
        ];
        peer.done(peek.id, Ok(())).unwrap();

        let moving = peer.next_invoke().unwrap();
        // The invoke before is over: nothing can be run for it any more.
        let late = peer
            .run_command(peek.id, "forward-char", Vec::new())
            .unwrap();
        let more = vec![
            peer.run_command(moving.id, "newline", Vec::new()).unwrap(),
            peer.run_command(moving.id, "save-buffer", Vec::new())
                .unwrap(),
            peer.run_command(moving.id, "backward-char", Vec::new())
                .unwrap(),
            peer.create_buffer(Some(moving.id), "out", "", false)
                .unwrap(),
        ];
        tx.send((at_boot, replies, late, more)).unwrap();
        peer.done(moving.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    type_text(&mut session, "ab");
    let logged = session.editor.log().len();
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c p")),
        InvokeOutcome::Done
    );
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c m")),
        InvokeOutcome::Done
    );
    let (at_boot, replies, late, more) = rx.recv().unwrap();
    assert!(at_boot.is_ok());
    let kinds: Vec<String> = replies.into_iter().map(kind).collect();
    assert_eq!(
        kinds,
        [
            error_kind::EFFECT_DENIED,
            error_kind::EFFECT_DENIED,
            error_kind::UNKNOWN_COMMAND,
            error_kind::NOT_RUNNING,
            error_kind::NOT_RUNNING,
        ]
    );
    assert_eq!(kind(late), error_kind::NOT_RUNNING);
    let [newline, save, back, made] = <[Reply; 4]>::try_from(more).unwrap();
    assert_eq!(kind(newline), error_kind::EFFECT_DENIED);
    let save = save.unwrap_err();
    assert_eq!(save.kind, error_kind::EFFECT_DENIED);
    assert!(
        save.message.contains("move") && save.message.contains("save-buffer"),
        "{save}"
    );
    // A local command may move point and make a buffer.
    assert!(back.is_ok());
    assert!(made.is_ok());
    assert_eq!(session.editor.point(), 1);
    // Nothing that was refused ran.
    assert_eq!(session.editor.text(), "ab");
    assert_eq!(session.editor.log().len(), logged);

    drop(session);
    peer.join().unwrap();
}

// spec: input/commands#R13
#[test]
fn a_batch_is_held_to_its_invokes_effect_class() {
    let (tx, rx) = mpsc::channel();
    let (mut session, _wake, peer) = start(LONG, move |mut peer| {
        peer.handshake().unwrap();
        define(&mut peer, "peek", Effect::Pure, "C-c p");
        define(&mut peer, "move", Effect::Local, "C-c m");
        peer.ready().unwrap();

        let peek = peer.next_invoke().unwrap();
        let replies = vec![
            peer.ops(Some(peek.id), peek.buffer, insert(0, "x"))
                .unwrap(),
            peer.ops(Some(peek.id), peek.buffer, vec![Op::SetPoint { pos: 0 }])
                .unwrap(),
        ];
        peer.done(peek.id, Ok(())).unwrap();

        let moving = peer.next_invoke().unwrap();
        let more = vec![
            peer.ops(Some(moving.id), moving.buffer, insert(0, "x"))
                .unwrap(),
            peer.ops(
                Some(moving.id),
                moving.buffer,
                vec![Op::SetPoint { pos: 1 }],
            )
            .unwrap(),
        ];
        peer.done(moving.id, Ok(())).unwrap();
        tx.send((replies, more)).unwrap();
        peer.wait_closed();
    });
    type_text(&mut session, "ab");
    let logged = session.editor.log().len();
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c p")),
        InvokeOutcome::Done
    );
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c m")),
        InvokeOutcome::Done
    );
    let (replies, more) = rx.recv().unwrap();
    let errors: Vec<WireError> = replies.into_iter().map(Reply::unwrap_err).collect();
    assert!(errors.iter().all(|e| e.kind == error_kind::EFFECT_DENIED));
    assert_eq!(
        errors[0].message,
        "peek is declared pure and may not edit, which is reversible"
    );
    let [edit, moved] = <[Reply; 2]>::try_from(more).unwrap();
    assert_eq!(
        edit.unwrap_err().message,
        "move is declared local and may not edit, which is reversible"
    );
    assert!(moved.is_ok());
    assert_eq!(session.editor.text(), "ab");
    assert_eq!(session.editor.point(), 1);
    assert_eq!(session.editor.log().len(), logged);

    drop(session);
    peer.join().unwrap();
}

/// Lisp cannot redefine a native command (security audit A-12): describe-key would say
/// whatever source it claimed.
// spec: input/commands#R4
#[test]
fn a_native_command_cannot_be_redefined_from_lisp() {
    let (tx, rx) = mpsc::channel();
    let (session, _wake, peer) = start(LONG, move |mut peer| {
        peer.handshake().unwrap();
        let replies = vec![
            peer.define_command("save-buffer", Effect::Pure, "", "lisp/init/files.rkt", 1)
                .unwrap(),
            peer.define_command("my-own", Effect::Pure, "", "x.rkt", 1)
                .unwrap(),
        ];
        peer.ready().unwrap();
        tx.send(replies).unwrap();
        peer.wait_closed();
    });
    let [native, own] = <[Reply; 2]>::try_from(rx.recv().unwrap()).unwrap();
    let error = native.unwrap_err();
    assert!(error.message.contains("native command"), "{error}");
    assert!(own.is_ok());
    let spec = session.editor.command("save-buffer").unwrap();
    assert_eq!(spec.effect, Effect::External);
    assert!(spec.source.file.ends_with("files.rs"), "{:?}", spec.source);
    drop(session);
    peer.join().unwrap();
}

// ----- run-command: Lisp commands ------------------------------------------------------------

// spec: input/commands#R35, lisp/runtime#R37
#[test]
fn a_lisp_command_runs_lisp_commands_and_all_of_it_is_one_undo_step() {
    // The reference runtime's upcase-two-words runs upcase-word-at-point, a command of the same
    // runtime, twice through run-command, and then the native forward-char.
    let (mut session, _wake, peer) = start(LONG, |mut peer| {
        peer.handshake().unwrap();
        testing::register_upcase(&mut peer).unwrap();
        testing::register_upcase_two(&mut peer).unwrap();
        peer.ready().unwrap();
        testing::serve_invokes(peer).unwrap();
    });
    type_text(&mut session, "one two three");
    goto(&mut session, 0);
    let steps = session.editor.undo_tree().len();
    let logged = session.editor.log().len();

    assert_eq!(
        press(&mut session, testing::UPCASE_TWO_KEY),
        SessionOutcome::Lisp {
            command: testing::UPCASE_TWO_COMMAND.into(),
            outcome: InvokeOutcome::Done
        }
    );
    assert_eq!(session.editor.text(), "ONE TWO three");
    assert_eq!(session.editor.point(), 8);
    // Each upcase-word-at-point sent two batches under its own invoke id; the log has all four, and
    // they are one undo step with the outer command.
    let new = &session.editor.log()[logged..];
    assert_eq!(new.len(), 4);
    assert!(new.iter().all(|txn| txn.source == TxnSource::Lisp));
    assert_eq!(session.editor.undo_tree().len(), steps + 1);
    assert!(session.editor.undo());
    assert_eq!(session.editor.text(), "one two three");
    // Nothing is left running.
    assert!(session.host().unwrap().background().is_empty());
    // The inner command still works by itself, as a step of its own.
    goto(&mut session, 0);
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    assert_eq!(session.editor.text(), "ONE two three");

    drop(session);
    peer.join().unwrap();
}

static DEEPER_RUNS: AtomicU32 = AtomicU32::new(0);

/// A command that runs itself through `run-command` and fails with what that returns.
fn deeper(peer: &mut FakePeer, invoke: &Invoke) -> Result<Result<(), WireError>, PeerError> {
    DEEPER_RUNS.fetch_add(1, Ordering::SeqCst);
    let reply = peer.run_command_serving(invoke.id, "deeper", Vec::new(), deeper)?;
    Ok(reply.map(|_| ()))
}

// spec: input/commands#R63, lisp/runtime#R37
#[test]
fn lisp_commands_nest_up_to_the_limit_and_no_deeper() {
    let (mut session, _wake, peer) = start(LONG, |mut peer| {
        peer.handshake().unwrap();
        define(&mut peer, "deeper", Effect::Reversible, "C-c d");
        peer.ready().unwrap();
        let invoke = peer.next_invoke().unwrap();
        let result = deeper(&mut peer, &invoke).unwrap();
        peer.done(invoke.id, result).unwrap();
        peer.wait_closed();
    });
    let error = match lisp_outcome(press(&mut session, "C-c d")) {
        InvokeOutcome::Failed(error) => error,
        other => panic!("{other:?}"),
    };
    assert_eq!(error.kind, error_kind::TOO_DEEP);
    // The command a key ran, and the limit's worth of commands below it.
    assert_eq!(DEEPER_RUNS.load(Ordering::SeqCst), MAX_COMMAND_DEPTH + 1);
    assert!(session.lisp_alive());
    drop(session);
    peer.join().unwrap();
}

// spec: input/commands#R49, input/commands#R51, input/commands#R52, lisp/runtime#R36
#[test]
fn a_nested_lisp_command_cannot_hold_the_host_and_cancel_ends_the_whole_chain() {
    let budget = Duration::from_millis(20);
    let (tx, rx) = mpsc::channel();
    let (mut session, wake, peer) = start(budget, move |mut peer| {
        boot(&mut peer);
        let outer = peer.next_invoke().unwrap();
        let request = peer
            .send_run_command(outer.id, testing::UPCASE_COMMAND, Vec::new(), None)
            .unwrap();
        let inner = peer.next_invoke().unwrap();
        assert_eq!(inner.request, Some(request));
        assert_eq!(outer.request, None);
        // Neither ends by itself. The host asks for the command it knows, the outer one.
        match peer.next_notice().unwrap() {
            CoreToLisp::Cancel { id } => assert_eq!(id, outer.id),
            other => panic!("{other:?}"),
        }
        // The runtime unwinds from the inside out.
        peer.done(inner.id, Err(cancelled())).unwrap();
        let reply = peer.reply_to(request).unwrap();
        peer.done(outer.id, Err(cancelled())).unwrap();
        tx.send(reply).unwrap();
        peer.wait_closed();
    });
    type_text(&mut session, "abc");
    let started = Instant::now();
    let id = match lisp_outcome(press(&mut session, "C-c u")) {
        InvokeOutcome::Background(id) => id,
        other => panic!("{other:?}"),
    };
    edom_test_support::timing_assert!(
        started.elapsed() < budget + MARGIN,
        "{:?}",
        started.elapsed()
    );
    // Only the command the key ran is in the background; its nested invoke is the host's
    // own business.
    assert_eq!(session.host().unwrap().background(), [id]);
    type_text(&mut session, "d");
    assert_eq!(session.editor.text(), "abcd");

    press(&mut session, "C-g");
    let completed = testing::pump_until_completed(&mut session, &wake, 1, LONG);
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].0, id);
    assert_eq!(
        completed[0].1.as_ref().unwrap_err().kind,
        error_kind::CANCELLED
    );
    // The run-command was answered with the inner command's error.
    assert_eq!(kind(rx.recv().unwrap()), error_kind::CANCELLED);
    assert!(session.host().unwrap().background().is_empty());
    assert_eq!(session.cancel_background(), 0);
    drop(session);
    peer.join().unwrap();
}

// spec: input/commands#R60, input/commands#R64, lisp/runtime#R32
#[test]
fn a_command_that_ends_before_its_nested_command_leaves_nothing_waiting() {
    let (tx, rx) = mpsc::channel();
    let (mut session, _wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        let outer = peer.next_invoke().unwrap();
        let request = peer
            .send_run_command(outer.id, testing::UPCASE_COMMAND, Vec::new(), None)
            .unwrap();
        let inner = peer.next_invoke().unwrap();
        // The outer command gives up without running the inner one. Its request is
        // answered all the same, and a `done` for the inner invoke afterwards is ignored.
        peer.done(outer.id, Ok(())).unwrap();
        let orphaned = peer.reply_to(request).unwrap();
        peer.done(inner.id, Ok(())).unwrap();
        // Nothing can be run for the inner invoke any more.
        let late = peer
            .run_command(inner.id, "forward-char", Vec::new())
            .unwrap();
        tx.send((orphaned, late)).unwrap();
        // The next invoke is served as usual.
        let next = peer.next_invoke().unwrap();
        testing::upcase_word(&mut peer, &next).unwrap();
        peer.done(next.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    type_text(&mut session, "abc def");
    goto(&mut session, 0);
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    let (orphaned, late) = rx.recv().unwrap();
    assert_eq!(kind(orphaned), error_kind::CANCELLED);
    assert_eq!(kind(late), error_kind::NOT_RUNNING);
    assert_eq!(session.editor.text(), "ABC def");
    assert!(session.lisp_alive());
    drop(session);
    peer.join().unwrap();
}

// ----- prompts and buffers -------------------------------------------------------------------

// spec: input/commands#R48, input/commands#R67, lisp/runtime#R30
#[test]
fn a_command_that_prompts_returns_at_once_with_its_prompt_open() {
    let (tx, rx) = mpsc::channel();
    let (mut session, _wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        let asked = peer
            .run_command(invoke.id, "switch-to-buffer", Vec::new())
            .unwrap();
        // The minibuffer is the current buffer now, not the buffer of the invoke.
        let after = peer
            .run_command(invoke.id, "forward-char", Vec::new())
            .unwrap();
        // The command's own buffer can still be edited.
        peer.ops(Some(invoke.id), invoke.buffer, insert(0, ">"))
            .unwrap()
            .unwrap();
        tx.send((asked, after)).unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    type_text(&mut session, "ab");
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    let (asked, after) = rx.recv().unwrap();
    match asked.unwrap() {
        Value::List(items) => assert_eq!(items[1], Value::Bool(true), "a prompt is open"),
        other => panic!("{other:?}"),
    }
    assert_eq!(kind(after), error_kind::NOT_CURRENT);
    // The prompt is the user's to answer, as if a key had opened it.
    let prompt = session.editor.minibuffer().expect("the prompt is open");
    assert_eq!(prompt.prompt(), "Switch to buffer: ");
    type_text(&mut session, "fresh");
    press(&mut session, "RET");
    assert!(session.editor.minibuffer().is_none());
    let current = session.editor.current_buffer();
    assert_eq!(session.editor.buffer_name(current), Some("fresh"));
    assert_eq!(session.editor.buffer(1).unwrap().text(), ">ab");

    drop(session);
    peer.join().unwrap();
}

fn pairs(value: Value) -> Vec<(u64, String)> {
    let Value::List(items) = value else {
        panic!("{value:?}");
    };
    items
        .into_iter()
        .map(|item| match item {
            Value::List(pair) => match pair.as_slice() {
                [Value::Int(id), Value::Str(name)] => (*id as u64, name.clone()),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        })
        .collect()
}

#[test]
fn lisp_makes_lists_shows_and_kills_buffers() {
    let (tx, rx) = mpsc::channel();
    let (mut session, _wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        let first = peer
            .create_buffer(Some(invoke.id), "*outline*", "Guide\nUse\n", false)
            .unwrap()
            .unwrap();
        let second = peer
            .create_buffer(Some(invoke.id), "*outline*", "", true)
            .unwrap()
            .unwrap();
        let listed = peer.query(invoke.buffer, Query::Buffers).unwrap().unwrap();
        let (Value::List(first), Value::List(second)) = (first, second) else {
            panic!("create-buffer answers (ID \"name\")");
        };
        let (Value::Int(first_id), Value::Int(second_id)) = (&first[0], &second[0]) else {
            panic!("ids");
        };
        // The second buffer is shown, so it is current: commands run there, by name.
        let run = |peer: &mut FakePeer, buffer: i64, command: &str, args: Vec<Value>| {
            let id = peer.fresh_id();
            peer.send(&LispToCore::RunCommand {
                id,
                invoke: Some(invoke.id),
                buffer: Some(buffer as u64),
                command: command.into(),
                args,
                prefix_arg: None,
                package: None,
                original: false,
            })
            .unwrap();
            peer.reply_to(id).unwrap()
        };
        let stale = peer
            .run_command(invoke.id, "forward-char", Vec::new())
            .unwrap();
        let switched = run(
            &mut peer,
            *second_id,
            "switch-to-buffer",
            vec![Value::Int(*first_id)],
        );
        let killed = run(
            &mut peer,
            *first_id,
            "kill-buffer",
            vec![Value::Str("*outline*<2>".into())],
        );
        let left = peer.query(invoke.buffer, Query::Buffers).unwrap().unwrap();
        tx.send((
            first.clone(),
            second.clone(),
            listed,
            stale,
            switched,
            killed,
            left,
        ))
        .unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    let steps = session.editor.undo_tree().len();
    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    let (first, second, listed, stale, switched, killed, left) = rx.recv().unwrap();
    let (Value::Int(first_id), Value::Int(second_id)) = (&first[0], &second[0]) else {
        panic!("ids");
    };
    let (first_id, second_id) = (*first_id as u64, *second_id as u64);
    assert_eq!(first[1], Value::Str("*outline*".into()));
    assert_eq!(second[1], Value::Str("*outline*<2>".into()), "made unique");
    assert_eq!(
        pairs(listed),
        [
            (1, "*scratch*".to_owned()),
            (first_id, "*outline*".to_owned()),
            (second_id, "*outline*<2>".to_owned()),
        ]
    );
    // A command for a buffer keys do not act on runs there, made current for it (decision
    // 0122).
    assert!(stale.is_ok(), "{stale:?}");
    assert!(switched.is_ok(), "{switched:?}");
    assert!(killed.is_ok(), "{killed:?}");
    assert_eq!(
        pairs(left),
        [
            (1, "*scratch*".to_owned()),
            (first_id, "*outline*".to_owned())
        ]
    );
    let editor = &session.editor;
    assert_eq!(editor.current_buffer(), first_id);
    assert_eq!(editor.text(), "Guide\nUse\n");
    assert!(editor.buffer(second_id).is_none());
    // Buffers are not transactions.
    assert_eq!(editor.undo_tree().len(), steps);

    drop(session);
    peer.join().unwrap();
}

// ----- elements ------------------------------------------------------------------------------

// spec: core/tree#R43
#[test]
fn the_elements_query_crosses_the_wire_with_a_cursor() {
    let (tx, rx) = mpsc::channel();
    let (mut session, _wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        let invoke = peer.next_invoke().unwrap();
        let ask = |peer: &mut FakePeer, limit: u64, after: Option<u64>| {
            peer.query(
                invoke.buffer,
                Query::Elements {
                    root: None,
                    matching: ElementMatch::Role(vec!["heading".into()]),
                    attrs: vec!["id".into()],
                    limit,
                    after,
                },
            )
            .unwrap()
        };
        let whole = ask(&mut peer, 10, None);
        let head = ask(&mut peer, 1, None);
        let next = match &head {
            Ok(Value::List(parts)) => match &parts[1] {
                Value::Int(node) => Some(*node as u64),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        let tail = ask(&mut peer, 10, next);
        let bad = peer
            .query(
                invoke.buffer,
                Query::Elements {
                    root: None,
                    matching: ElementMatch::Role(vec!["wizard".into()]),
                    attrs: Vec::new(),
                    limit: 1,
                    after: None,
                },
            )
            .unwrap();
        tx.send((whole, head, tail, bad)).unwrap();
        peer.done(invoke.id, Ok(())).unwrap();
        peer.wait_closed();
    });
    let text = |content: &str| NodeSpec::Text(content.to_owned());
    let heading = |name: &str, id: &str, content: &str| NodeSpec::Element {
        name: name.to_owned(),
        attrs: vec![("id".to_owned(), id.to_owned())],
        children: vec![text(content)],
    };
    let body = NodeSpec::Element {
        name: "body".into(),
        attrs: Vec::new(),
        children: vec![
            heading("h1", "a", "Guide"),
            NodeSpec::Element {
                name: "p".into(),
                attrs: Vec::new(),
                children: vec![text("Words.")],
            },
            heading("h2", "b", "Use"),
        ],
    };
    let buffer = session.editor.current_buffer();
    session.editor.attach_document(buffer, &body).unwrap();
    assert_eq!(session.editor.text(), "Guide\nWords.\nUse");
    let h1 = session.editor.tree().element_by_id(0, "a").unwrap() as i64;
    let h2 = session.editor.tree().element_by_id(0, "b").unwrap() as i64;

    assert_eq!(
        lisp_outcome(press(&mut session, "C-c u")),
        InvokeOutcome::Done
    );
    let (whole, head, tail, bad) = rx.recv().unwrap();
    let item = |node: i64, tag: &str, start: i64, id: &str| {
        Value::List(vec![
            Value::Int(node),
            Value::Str(tag.into()),
            Value::Str("heading".into()),
            Value::Int(start),
            Value::List(vec![Value::List(vec![
                Value::Str("id".into()),
                Value::Str(id.into()),
            ])]),
        ])
    };
    let first = item(h1, "h1", 0, "a");
    let second = item(h2, "h2", 13, "b");
    assert_eq!(
        whole,
        Ok(Value::List(vec![
            Value::List(vec![first.clone(), second.clone()]),
            Value::nil()
        ]))
    );
    assert_eq!(
        head,
        Ok(Value::List(vec![Value::List(vec![first]), Value::Int(h1)]))
    );
    assert_eq!(
        tail,
        Ok(Value::List(vec![Value::List(vec![second]), Value::nil()]))
    );
    assert_eq!(kind(bad), error_kind::BAD_MESSAGE);

    drop(session);
    peer.join().unwrap();
}

// spec: lisp/runtime#R12, lisp/runtime#R48
#[test]
fn malformed_version_3_requests_are_answered_with_bad_message() {
    let (tx, rx) = mpsc::channel();
    let (mut session, wake, peer) = start(LONG, move |mut peer| {
        boot(&mut peer);
        let mut replies = Vec::new();
        for payload in [
            "(run-command (id 900) (invoke 1) (command 7))",
            "(create-buffer (id 901) (invoke ()) (name ()))",
            "(query (id 902) (buffer 1) (get elements () (kind \"x\") () 1 ()))",
        ] {
            peer.send_text(payload).unwrap();
            let id = payload[payload.find("(id ").unwrap() + 4..]
                .split(')')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            replies.push(peer.reply_to(id).unwrap());
        }
        tx.send(replies).unwrap();
        peer.wait_closed();
    });
    let deadline = Instant::now() + LONG;
    let replies = loop {
        session.pump();
        if let Ok(replies) = rx.try_recv() {
            break replies;
        }
        // The last reply may be on its way to the peer when the host has nothing more to
        // wake for: look again after a moment either way.
        assert!(
            Instant::now() < deadline,
            "the requests were never answered"
        );
        wake.wait(Duration::from_millis(10));
    };
    for reply in replies {
        assert_eq!(kind(reply), error_kind::BAD_MESSAGE);
    }
    assert!(session.lisp_alive());
    drop(session);
    peer.join().unwrap();
}
