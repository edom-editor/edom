//! Progress reporters and cancellation (decision 0102): a job a command starts shows in
//! the mode line; `C-g` right after the command cancels it, and not once the owner has run
//! another; a Lisp command's reporter is done when its invocation ends.

use std::sync::{Arc, Mutex};

use edom_core::progress::ProgressReporter;
use edom_core::{here, Command, Editor, Effect, KeyChord, KeySeq, Value, GLOBAL_LAYER};

fn key(ed: &mut Editor, keys: &str) {
    let keys: KeySeq = keys.parse().expect("key syntax");
    for chord in keys.chords() {
        ed.handle_key(*chord);
    }
}

/// An editor with `C-c j`, which starts a job that reports progress and keeps it where
/// the test sees it.
fn editor() -> (Editor, Arc<Mutex<Vec<ProgressReporter>>>) {
    let mut ed = Editor::new();
    let jobs: Arc<Mutex<Vec<ProgressReporter>>> = Arc::default();
    let kept = jobs.clone();
    ed.define_command(
        Command::new("start-job", Effect::Local, "Start a job.", here!())
            .keys(&[(GLOBAL_LAYER, "C-c j")])
            .run(move |ed, _| {
                let reporter = ed.make_progress_reporter("Counting", Some((0, 10)));
                kept.lock().unwrap().push(reporter);
                Ok(())
            }),
    );
    (ed, jobs)
}

// spec: input/commands#R53
#[test]
fn c_g_cancels_the_job_of_the_command_just_run_and_the_mode_line_shows_it() {
    let (mut ed, jobs) = editor();
    key(&mut ed, "C-c j");
    let job = jobs.lock().unwrap()[0].clone();
    job.update(4);
    let shown = ed.buffer_job(ed.current_buffer()).expect("shown");
    assert_eq!(shown.text, "Counting 40%");
    assert_eq!(shown.fraction, Some(400));
    // Another job: the newest is shown, with the count of the others.
    key(&mut ed, "C-c j");
    assert_eq!(
        ed.buffer_job(ed.current_buffer()).unwrap().text,
        "Counting +1"
    );
    // C-g reaches the job of the command just run, not the earlier one.
    key(&mut ed, "C-g");
    let both = jobs.lock().unwrap().clone();
    assert!(both[1].is_cancelled() && both[1].token().is_cancelled());
    assert!(!both[0].is_cancelled(), "the owner had moved on from it");
    assert_eq!(ed.message(), Some("Quit: the job was cancelled"));
    // progress-cancel reaches any; done, it is no longer shown.
    ed.run_command_with_args("progress-cancel", None, vec![Value::Str("Counting".into())]);
    assert!(both[0].is_cancelled());
    for job in &both {
        job.done();
    }
    assert_eq!(ed.buffer_job(ed.current_buffer()), None);
    assert!(ed.progress_reporters().is_empty());
}

// spec: input/commands#R53
#[test]
fn a_job_started_outside_a_command_is_the_editors_and_c_g_leaves_it() {
    let (mut ed, _) = editor();
    let job = ed.make_progress_reporter("Refreshing", None);
    ed.handle_key(KeyChord::ctrl('g'));
    assert!(!job.is_cancelled());
    assert_eq!(
        ed.buffer_job(ed.current_buffer()).unwrap().text,
        "Refreshing"
    );
    drop(job);
    assert_eq!(
        ed.buffer_job(ed.current_buffer()),
        None,
        "its last handle went"
    );
}

// spec: input/commands#R54
#[test]
fn a_lisp_commands_reporter_is_done_when_its_invocation_ends() {
    let mut ed = Editor::new();
    ed.set_every_package_owner_for_tests();
    ed.define_lisp_command(
        edom_core::CommandSpec {
            name: "count-things".into(),
            effect: Effect::Pure,
            doc: String::new(),
            source: edom_core::SourceLoc {
                file: "mine.rkt".into(),
                line: 1,
            },
        },
        "mine.rkt".into(),
    );
    let buffer = ed.current_buffer();
    let update = |ed: &mut Editor, value: i64| {
        ed.run_command_for_invoke(
            7,
            ("count-things", Effect::Pure),
            buffer,
            "progress-reporter-update",
            None,
            vec![
                Value::Int(1),
                Value::Str("Counting things".into()),
                Value::Int(0),
                Value::Int(4),
                Value::Int(value),
            ],
        )
        .unwrap();
    };
    update(&mut ed, 1);
    update(&mut ed, 2);
    assert_eq!(ed.progress_reporters().len(), 1);
    assert_eq!(ed.buffer_job(buffer).unwrap().text, "Counting things 50%");
    // Outside a Lisp command it is refused.
    let refused = ed.run_command_with_args(
        "progress-reporter-update",
        None,
        vec![Value::Int(1), Value::Str("x".into())],
    );
    assert!(
        matches!(refused, edom_core::KeyOutcome::Failed { .. }),
        "{refused:?}"
    );
    ed.progress_invoke_ended(7);
    assert!(ed.progress_reporters().is_empty());
}

/// A job for a buffer (Agda checking a file) shows on that buffer's mode line alone; a job
/// for none shows on every buffer's.
// spec: input/commands#R101
#[test]
fn a_job_for_a_buffer_shows_only_on_its_mode_line() {
    let (mut ed, jobs) = editor();
    let own = ed.current_buffer();
    let other = ed.create_buffer("other");
    key(&mut ed, "C-c j");
    let job = jobs.lock().unwrap()[0].clone();
    assert!(
        ed.buffer_job(other).is_some(),
        "for no buffer: shown everywhere"
    );
    job.set_buffer(own);
    assert_eq!(job.buffer(), Some(own));
    assert_eq!(ed.buffer_job(own).unwrap().text, "Counting");
    assert_eq!(ed.buffer_job(other), None);
    job.done();
}
