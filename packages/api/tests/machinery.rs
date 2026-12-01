//! The shared machinery packages build on (spec/packages/model.md, shared machinery;
//! decision 0179), as a package uses it: a toy package of `edom_api` only, driven through
//! the core's editor.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use edom_api::host::Host;
use edom_api::job::{Job, JobId};
use edom_api::package::{Manifest, NativePackage};
use edom_api::{here, Command, Ed, Effect, WireError};
use edom_core::Editor;

/// What the toy's jobs did, in order, kept as its state.
#[derive(Default)]
struct Log(Vec<String>);

fn log(ed: &mut Ed, line: impl Into<String>) {
    if let Some(log) = ed.package_state_mut::<Log>() {
        log.0.push(line.into());
    }
}

/// The gate a job's work waits at, and what the test reads of a job, by the test.
#[derive(Default)]
struct Gate {
    open: Mutex<Option<Receiver<()>>>,
    job: Mutex<Option<JobId>>,
    cancelled: Mutex<Option<bool>>,
}

static GATE: std::sync::OnceLock<Gate> = std::sync::OnceLock::new();

fn gate() -> &'static Gate {
    GATE.get_or_init(Gate::default)
}

fn enable(ed: &mut Ed) -> Result<(), WireError> {
    ed.set_package_state(Log::default());
    ed.define_command(
        Command::new("worker-run", Effect::Local, "Run a job.", here!()).run(|ed, _| {
            let held = gate().open.lock().unwrap().take();
            let id = ed.spawn_job(
                Job::new("worker"),
                move |ctx| {
                    ctx.post(|ed| log(ed, "first post"));
                    let poster = ctx.poster();
                    std::thread::spawn(move || poster.post(|ed| log(ed, "second post")))
                        .join()
                        .unwrap();
                    if let Some(held) = held {
                        let _ = held.recv();
                    }
                    ctx.is_cancelled()
                },
                |ed, cancelled| {
                    *gate().cancelled.lock().unwrap() = Some(cancelled);
                    log(ed, format!("then {cancelled}"));
                },
            )?;
            *gate().job.lock().unwrap() = Some(id);
            log(ed, "started");
            Ok(())
        }),
    );
    ed.define_command(
        Command::new("worker-soon", Effect::Local, "Answer soon.", here!()).run(|ed, _| {
            ed.run_soon(|ed| log(ed, "soon"));
            log(ed, "asked");
            Ok(())
        }),
    );
    Ok(())
}

fn worker() -> NativePackage {
    NativePackage {
        manifest: || Manifest::new("worker", "1", "Runs jobs for the tests"),
        enable,
        disable: None,
        on_set: None,
    }
}

fn editor() -> Editor {
    let mut ed = Editor::new();
    edom_api::host::register(&mut ed, worker());
    ed
}

fn lines(ed: &Editor) -> Vec<String> {
    ed.view()
        .package_state::<Log>()
        .map(|l| l.0.clone())
        .unwrap_or_default()
}

/// Poll until `done`, or fail after ten seconds.
fn poll_until(ed: &mut Editor, done: impl Fn(&Editor) -> bool) {
    let start = Instant::now();
    while !done(ed) {
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", lines(ed));
        ed.poll_background();
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Hold the next job's work until the sender is dropped or sent to.
fn hold_next_job() -> Sender<()> {
    let (open, held) = channel();
    *gate().open.lock().unwrap() = Some(held);
    open
}

// The tests share the gate: one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

// spec: packages/model#R28
#[test]
fn a_jobs_posts_and_then_run_on_the_editors_thread_in_order() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut ed = editor();
    ed.run_command("worker-run", None);
    let id = gate().job.lock().unwrap().expect("started");
    poll_until(&mut ed, |ed| lines(ed).len() == 4);
    assert_eq!(
        lines(&ed),
        ["started", "first post", "second post", "then false"]
    );
    assert!(!ed.api().job_running(id));
}

// spec: packages/model#R29
#[test]
fn run_soon_runs_at_the_next_poll_and_not_before() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut ed = editor();
    ed.run_command("worker-soon", None);
    assert_eq!(lines(&ed), ["asked"]);
    ed.poll_background();
    assert_eq!(lines(&ed), ["asked", "soon"]);
}

// spec: packages/model#R30
#[test]
fn nothing_of_a_job_runs_once_its_package_is_disabled() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut ed = editor();
    let open = hold_next_job();
    *gate().cancelled.lock().unwrap() = None;
    ed.run_command("worker-run", None);
    let id = gate().job.lock().unwrap().expect("started");
    ed.package_disable("worker").unwrap();
    assert!(!ed.api().job_running(id));
    open.send(()).unwrap();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(200) {
        ed.poll_background();
        std::thread::sleep(Duration::from_millis(5));
    }
    // The package's state went with it, and its job's `then` never ran.
    assert!(lines(&ed).is_empty());
    assert_eq!(*gate().cancelled.lock().unwrap(), None);
}

// spec: packages/model#R36
#[test]
fn state_or_default_makes_the_state_once_and_it_goes_with_the_package() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut ed = editor();
    #[derive(Default)]
    struct Count(u32);
    edom_api::host::register(
        &mut ed,
        NativePackage {
            manifest: || Manifest::new("counter", "1", "Counts"),
            enable: |ed| {
                ed.package_state_or_default::<Count>().0 += 1;
                ed.package_state_or_default::<Count>().0 += 1;
                Ok(())
            },
            disable: None,
            on_set: None,
        },
    );
    assert_eq!(ed.view().package_state::<Count>().map(|c| c.0), Some(2));
    ed.package_disable("counter").unwrap();
    assert!(ed.view().package_state::<Count>().is_none());
}

// spec: packages/model#R37
#[test]
fn display_buffer_reuses_splits_or_takes_another_window() {
    use edom_api::{Direction, DisplayAction};
    let mut ed = Editor::new();
    let info = ed.create_buffer("*info*");
    let first = ed.selected_window();
    // Split off on a side, about the cells asked for and never more than half.
    let beside = DisplayAction::new().side(Direction::Right).cells(10_000);
    let window = ed.api().display_buffer(info, &beside).unwrap();
    assert_ne!(window, first);
    assert_eq!(ed.window_buffer(window), Some(info));
    assert_eq!(ed.selected_window(), first, "nothing selected unless asked");
    let share = ed
        .api()
        .window_share(window, edom_api::Axis::Columns)
        .unwrap();
    assert!((share - 0.5).abs() < 1e-6, "{share}");
    // Shown already in this workspace: that window, nothing split.
    let again = ed.api().display_buffer(info, &beside.select(true)).unwrap();
    assert_eq!(again, window);
    assert_eq!(ed.windows().len(), 2);
    assert_eq!(ed.selected_window(), window);
    // No side: the other window.
    let other = ed.create_buffer("*other*");
    let shown = ed
        .api()
        .display_buffer(other, &DisplayAction::new())
        .unwrap();
    assert_eq!(shown, first);
    assert_eq!(ed.window_buffer(first), Some(other));
    // Reusing none splits even so.
    let third = ed
        .api()
        .display_buffer(
            other,
            &DisplayAction::new().side(Direction::Down).no_reuse(),
        )
        .unwrap();
    assert_eq!(ed.windows().len(), 3);
    assert_eq!(ed.window_buffer(third), Some(other));
}

// spec: packages/model#R38
#[test]
fn a_window_resized_by_hand_is_not_fitted_again() {
    use edom_api::{Axis, Direction, DisplayAction};
    let mut ed = Editor::new();
    let info = ed.create_buffer("*info*");
    let window = ed
        .api()
        .display_buffer(info, &DisplayAction::new().side(Direction::Right))
        .unwrap();
    let bounds = |_: Axis, _: (usize, usize), _: f64| (4, 6);
    assert!(ed.api().fit_window_unless_resized(window, bounds));
    let fitted = ed.api().window_share(window, Axis::Columns).unwrap();
    // Fitted again with nothing changed: still fitted.
    assert!(ed.api().fit_window_unless_resized(window, bounds));
    // The owner widens it: his size stays.
    ed.resize_window(window, Axis::Columns, 0.2).unwrap();
    let widened = ed.api().window_share(window, Axis::Columns).unwrap();
    assert!(widened > fitted);
    assert!(!ed.api().fit_window_unless_resized(window, bounds));
    assert_eq!(ed.api().window_share(window, Axis::Columns), Some(widened));
}

// spec: packages/model#R39
#[test]
fn replacing_an_owners_ranges_keeps_the_same_and_touches_no_other() {
    use edom_api::diagnostics::RangeSpec;
    let mut ed = Editor::new();
    let buffer = ed.create_buffer("text");
    ed.api()
        .replace_buffer_text(buffer, "one two three four", 0);
    let a = |s, e| RangeSpec::face(s, e, "a");
    ed.api()
        .replace_ranges_of(buffer, "me", vec![a(0, 3), a(4, 7)]);
    ed.api()
        .add_range(buffer, 0, 3, "other", Some("b"), edom_api::Value::nil())
        .unwrap();
    let id_of = |ed: &Editor, start| {
        ed.ranges(buffer)
            .iter()
            .find(|r| &*r.owner == "me" && r.start == start)
            .map(|r| r.id)
    };
    let kept = id_of(&ed, 0);
    ed.api()
        .replace_ranges_of(buffer, "me", vec![a(0, 3), a(8, 13)]);
    assert_eq!(id_of(&ed, 0), kept, "an unchanged range stays as it is");
    assert_eq!(id_of(&ed, 4), None);
    assert!(id_of(&ed, 8).is_some());
    let others: Vec<_> = ed
        .ranges(buffer)
        .iter()
        .filter(|r| &*r.owner == "other")
        .collect();
    assert_eq!(others.len(), 1);
    ed.api().replace_ranges_of(buffer, "me", Vec::new());
    assert_eq!(ed.ranges(buffer).len(), 1);
}

// spec: packages/model#R40, packages/model#R41
#[test]
fn diagnostics_are_ranges_by_severity_counted_and_walked_through() {
    use edom_api::diagnostics::{Diagnostic, Severity};
    let mut ed = Editor::new();
    let buffer = ed.create_buffer("code");
    ed.api().replace_buffer_text(buffer, "let x = y + z;\n", 0);
    let d = |start, end, severity, message: &str| Diagnostic {
        start,
        end,
        severity,
        message: message.to_owned(),
    };
    ed.api().set_diagnostics(
        buffer,
        "checker",
        vec![
            d(8, 9, Severity::Error, "no y"),
            d(4, 5, Severity::Warning, "unused x"),
            d(12, 13, Severity::Hint, "z?"),
        ],
    );
    assert_eq!(ed.api().diagnostic_counts(buffer, "checker"), (1, 1));
    let shown = ed.api().diagnostics_of(buffer, "checker");
    assert_eq!(shown.len(), 3);
    assert_eq!((shown[0].start, shown[0].severity), (4, Severity::Warning));
    let faces: Vec<_> = ed
        .ranges(buffer)
        .iter()
        .filter_map(|r| r.face.clone())
        .collect();
    assert!(faces.iter().any(|f| &**f == "error") && faces.iter().any(|f| &**f == "hint"));
    // Forward from 5 is the error at 8; past the last it wraps to the first.
    let next = |ed: &mut Editor, pos, forward| {
        ed.api()
            .next_diagnostic(buffer, "checker", pos, forward)
            .map(|d| d.start)
    };
    assert_eq!(next(&mut ed, 5, true), Some(8));
    assert_eq!(next(&mut ed, 12, true), Some(4));
    assert_eq!(next(&mut ed, 4, false), Some(12));
    ed.api().clear_diagnostics(buffer, "checker");
    assert_eq!(ed.api().diagnostic_counts(buffer, "checker"), (0, 0));
    assert!(ed.ranges(buffer).is_empty());
    assert_eq!(next(&mut ed, 0, true), None);
}

// spec: packages/model#R42, packages/model#R43, packages/model#R44
#[test]
fn next_error_moves_through_the_list_set_last_errors_first() {
    use edom_api::diagnostics::{Location, Place, Severity};
    let mut ed = Editor::new();
    let notes = ed.create_buffer("notes");
    ed.api().replace_buffer_text(notes, "one\ntwo\nthree\n", 0);
    let at = |pos, severity, message: &str| Location {
        place: Some(Place::Buffer { buffer: notes, pos }),
        severity,
        message: message.to_owned(),
    };
    ed.api().set_locations(
        "builder",
        vec![
            at(0, Severity::Warning, "w0"),
            at(4, Severity::Error, "e4"),
            at(8, Severity::Error, "e8"),
        ],
    );
    // With errors in the list, only the errors.
    ed.run_command("next-error", None);
    assert_eq!((ed.current_buffer(), ed.point()), (notes, 4));
    assert_eq!(ed.message(), Some("e4"));
    ed.run_command("next-error", None);
    assert_eq!(ed.point(), 8);
    // Past the last: no wrapping, and point stays.
    ed.run_command("next-error", None);
    assert_eq!(ed.point(), 8);
    ed.run_command("previous-error", None);
    assert_eq!(ed.point(), 4);
    ed.run_command("first-error", None);
    assert_eq!(ed.point(), 4);
    // A list without errors visits everything; set again, it starts again.
    ed.api().set_locations(
        "builder",
        vec![at(0, Severity::Warning, "w0"), at(8, Severity::Info, "i8")],
    );
    assert_eq!(
        ed.api()
            .next_location("builder", true)
            .map(|(n, l)| (n, l.message)),
        Some((0, "w0".to_owned()))
    );
    assert_eq!(
        ed.api().next_location("builder", true).map(|(n, _)| n),
        Some(1)
    );
    assert_eq!(ed.api().next_location("builder", true), None);
    ed.api().clear_locations("builder");
    assert!(!ed.api().has_locations("builder"));
}

/// An editor whose package `printer` may run the fake programs `processes` holds.
fn printing_editor(processes: &std::sync::Arc<edom_core::MemProcesses>) -> Editor {
    let mut ed = Editor::new();
    ed.set_process_runner(processes.clone());
    edom_api::host::register(
        &mut ed,
        NativePackage {
            manifest: || {
                let m = Manifest::new("printer", "1", "Prints for the tests");
                m.power(edom_api::package::Power::process("print"))
                    .power(edom_api::package::Power::process("hang"))
            },
            enable: |_| Ok(()),
            disable: None,
            on_set: None,
        },
    );
    ed
}

fn printing(name: &str, program: &str) -> edom_api::compile::Compile {
    let mut run = edom_api::compile::Compile::new(
        name,
        edom_api::process::ProcessCommand::new(program),
        edom_api::process::Principal::Core("printer"),
    );
    run.streams = edom_api::compile::Streams::OutputThenError;
    run
}

// spec: packages/model#R45, packages/model#R46
#[test]
fn a_process_buffer_keeps_the_end_of_what_its_run_printed() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    use edom_core::FakeRun;
    let processes = std::sync::Arc::new(edom_core::MemProcesses::new());
    processes.program("print", |_| {
        let mut run = FakeRun::prints("abc\r\ndéf\n").in_chunks_of(1);
        run.code = 2;
        run.stderr = "oops".to_owned();
        run
    });
    let mut ed = printing_editor(&processes);
    let ended = std::sync::Arc::new(Mutex::new(None));
    let seen = ended.clone();
    let mut run = printing("*print*", "print");
    run.cap = 6;
    ed.api()
        .compilation_start(
            run,
            |end| end.code,
            move |_, end, code| {
                *seen.lock().unwrap() = Some((end.code, code));
            },
        )
        .unwrap();
    let buffer = ed.api().compilation_buffer("*print*").expect("made now");
    poll_until(&mut ed, |_| ended.lock().unwrap().is_some());
    assert_eq!(*ended.lock().unwrap(), Some((Some(2), Some(2))));
    // Standard error after the output, \r\n as \n, the last six characters only.
    let kept = "déf\noops";
    let kept: String = kept.chars().skip(kept.chars().count() - 6).collect();
    assert_eq!(ed.api().compilation_output("*print*"), Some(kept.as_str()));
    assert_eq!(ed.buffer(buffer).unwrap().text(), kept);
    assert!(ed.buffer(buffer).unwrap().is_read_only());
}

// spec: packages/model#R47
#[test]
fn a_new_run_of_a_name_stops_the_one_before() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    use edom_core::FakeRun;
    let processes = std::sync::Arc::new(edom_core::MemProcesses::new());
    processes.program("hang", |_| FakeRun::prints("old\n").held());
    processes.program("print", |_| FakeRun::prints("new\n"));
    let mut ed = printing_editor(&processes);
    let thens = std::sync::Arc::new(Mutex::new(Vec::new()));
    let (first, second) = (thens.clone(), thens.clone());
    ed.api()
        .compilation_start(
            printing("*run*", "hang"),
            |_| (),
            move |_, _, ()| {
                first.lock().unwrap().push("old");
            },
        )
        .unwrap();
    poll_until(&mut ed, |ed| {
        ed.view().compilation_output("*run*") == Some("old\n")
    });
    assert!(ed.api().compilation_running("*run*"));
    ed.api()
        .compilation_start(
            printing("*run*", "print"),
            |_| (),
            move |_, _, ()| {
                second.lock().unwrap().push("new");
            },
        )
        .unwrap();
    poll_until(&mut ed, |_| thens.lock().unwrap().contains(&"new"));
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(100) {
        ed.poll_background();
    }
    assert_eq!(
        *thens.lock().unwrap(),
        ["new"],
        "the stopped run's then never ran"
    );
    assert_eq!(ed.api().compilation_output("*run*"), Some("new\n"));
    assert_eq!(processes.kills(), 1);
    assert!(!ed.api().compilation_running("*run*"));
}

// spec: packages/model#R48
#[test]
fn output_is_kept_and_shown_once_the_buffer_is_made() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    use edom_core::FakeRun;
    let processes = std::sync::Arc::new(edom_core::MemProcesses::new());
    processes.program("print", |_| FakeRun::prints("kept\n"));
    let mut ed = printing_editor(&processes);
    let mut run = printing("*later*", "print");
    run.show = false;
    let done = std::sync::Arc::new(Mutex::new(false));
    let seen = done.clone();
    ed.api()
        .compilation_start(run, |_| (), move |_, _, ()| *seen.lock().unwrap() = true)
        .unwrap();
    poll_until(&mut ed, |_| *done.lock().unwrap());
    assert!(ed.api().compilation_buffer("*later*").is_none());
    let buffer = ed.api().compilation_show("*later*").unwrap();
    assert_eq!(ed.buffer(buffer).unwrap().text(), "kept\n");
}

// spec: packages/model#R49, packages/lsp#R32
#[test]
fn restoring_a_snapshot_gives_the_text_and_its_saved_state_back() {
    use edom_api::TxnSource;
    let mut ed = Editor::new();
    let buffer = ed.create_buffer("code");
    ed.api().replace_buffer_text(buffer, "fn main() {}\n", 0);
    ed.api().mark_saved(buffer);
    let before = ed.api().text_snapshot(buffer).unwrap();
    assert!(!before.modified);
    ed.api()
        .replace_buffer_contents(buffer, "// a\nfn main() {}\n", TxnSource::Native)
        .unwrap();
    assert!(ed.buffer(buffer).unwrap().is_modified());
    ed.api()
        .restore_text(buffer, &before, TxnSource::Native)
        .unwrap();
    assert_eq!(ed.buffer(buffer).unwrap().text(), "fn main() {}\n");
    assert!(!ed.buffer(buffer).unwrap().is_modified());
    // The same text again changes nothing.
    assert!(!ed
        .api()
        .replace_buffer_contents(buffer, "fn main() {}\n", TxnSource::Native)
        .unwrap());
}

// spec: packages/model#R31
#[test]
fn a_cancelled_job_still_hands_back_what_its_work_returned() {
    let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut ed = editor();
    let open = hold_next_job();
    ed.run_command("worker-run", None);
    let id = gate().job.lock().unwrap().expect("started");
    assert!(ed.api().job_running(id));
    assert!(ed.api().cancel_job(id));
    drop(open);
    poll_until(&mut ed, |ed| {
        lines(ed).iter().any(|l| l.starts_with("then"))
    });
    assert_eq!(lines(&ed).last().map(String::as_str), Some("then true"));
    assert!(!ed.api().cancel_job(id), "an ended job is not running");
}
