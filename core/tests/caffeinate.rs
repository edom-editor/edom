//! `caffeinate`, `caffeinate-stop` and `caffeinate-status` (decision 0038), over a scripted
//! `/usr/bin/caffeinate` that runs until it is killed or released: the real one is never
//! run.

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{
    Editor, FakeRun, KeyChord, KeyOutcome, LocalTime, MemProcesses, NamedKey, Value,
    CAFFEINATE_PROGRAM,
};

/// 2026-11-17 10:00:00 UTC, the editor's clock in these tests.
const NOW: u64 = 1_794_909_600;

fn clock() -> u64 {
    NOW
}

/// Local time is UTC here.
fn utc(secs: i64) -> Option<LocalTime> {
    let of_day = secs.rem_euclid(86_400);
    Some(LocalTime {
        year: 2026,
        month: 11,
        day: 17,
        hour: (of_day / 3600) as u8,
        minute: (of_day / 60 % 60) as u8,
    })
}

/// An editor whose `/usr/bin/caffeinate` keeps running until killed or released.
fn editor() -> (Editor, Arc<MemProcesses>) {
    let mut ed = Editor::new();
    ed.set_clock(clock);
    ed.set_caffeinate_local_time(utc);
    let processes = Arc::new(MemProcesses::new());
    processes.program(CAFFEINATE_PROGRAM, |_| FakeRun::default().held());
    ed.set_process_runner(processes.clone());
    (ed, processes)
}

fn wait_for(ed: &mut Editor, what: &str, done: impl Fn(&Editor) -> bool) {
    let start = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out: {what}; message {:?}",
            ed.message()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn args(ed: &mut Editor, prefix: Option<i64>, time: &str) -> KeyOutcome {
    ed.run_command_with_args("caffeinate", prefix, vec![Value::Str(time.to_owned())])
}

fn ran(outcome: &KeyOutcome) {
    assert!(matches!(outcome, KeyOutcome::Ran { .. }), "{outcome:?}");
}

fn pid() -> String {
    std::process::id().to_string()
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn ret(ed: &mut Editor) {
    ed.handle_key(KeyChord::named(NamedKey::Return));
}

#[test]
fn a_duration_runs_caffeinate_with_t_and_the_display_kept_on() {
    let (mut ed, processes) = editor();
    ran(&args(&mut ed, None, "1h30m"));
    let spawned = processes.spawned();
    assert_eq!(spawned.len(), 1);
    assert_eq!(spawned[0].program, "/usr/bin/caffeinate");
    assert_eq!(spawned[0].args, ["-d", "-i", "-w", &pid(), "-t", "5400"]);
    assert_eq!(spawned[0].dir.as_deref(), Some(std::path::Path::new("/")));
    assert_eq!(
        ed.message(),
        Some("Keeping the Mac awake for 1:30, until 11:30 (caffeinate-stop)")
    );
    let state = ed.caffeinated().expect("it runs");
    assert!(!state.display_may_sleep);
    let left = state
        .until
        .unwrap()
        .saturating_duration_since(Instant::now());
    assert!(left > Duration::from_secs(5390) && left <= Duration::from_secs(5400));
}

#[test]
fn until_stopped_has_no_t_and_a_prefix_lets_the_display_sleep() {
    let (mut ed, processes) = editor();
    ran(&args(&mut ed, Some(4), "until stopped"));
    assert_eq!(processes.spawned()[0].args, ["-i", "-w", &pid()]);
    let state = ed.caffeinated().unwrap();
    assert_eq!(state.until, None);
    assert!(state.display_may_sleep);
    assert_eq!(
        ed.message(),
        Some("Keeping the Mac awake until stopped; the display may sleep (caffeinate-stop)")
    );
}

#[test]
fn a_number_is_minutes_and_a_clock_time_is_today_or_tomorrow() {
    let (mut ed, processes) = editor();
    ran(&ed.run_command_with_args("caffeinate", None, vec![Value::Int(45)]));
    ran(&args(&mut ed, None, "until 17:30"));
    ran(&args(&mut ed, None, "9:00"));
    ran(&args(&mut ed, None, "45s"));
    let t: Vec<String> = processes
        .spawned()
        .iter()
        .map(|c| c.args.last().unwrap().clone())
        .collect();
    assert_eq!(t, ["2700", "27000", "82800", "45"]);
}

#[test]
fn a_bad_time_is_refused_and_nothing_runs() {
    let (mut ed, processes) = editor();
    for bad in ["soon", "0", "25:00", "1h1h", ""] {
        let outcome = args(&mut ed, None, bad);
        assert!(
            matches!(outcome, KeyOutcome::Failed { .. }),
            "{bad}: {outcome:?}"
        );
    }
    let outcome = ed.run_command_with_args("caffeinate", None, vec![Value::Int(-3)]);
    assert!(matches!(outcome, KeyOutcome::Failed { .. }));
    assert!(processes.spawned().is_empty());
    assert_eq!(ed.caffeinated(), None);
}

#[test]
fn the_prompt_offers_times_and_takes_one_typed() {
    let (mut ed, processes) = editor();
    ed.run_command("caffeinate", None);
    let mb = ed.minibuffer().expect("it asks");
    assert_eq!(mb.prompt(), "Keep the Mac awake for: ");
    let offered: Vec<&str> = mb.candidates().iter().map(|c| c.text.as_str()).collect();
    assert_eq!(offered, ["30m", "1h", "2h", "4h", "8h", "until stopped"]);
    // `4` is four minutes, not the `4h` it would match.
    type_str(&mut ed, "4");
    ret(&mut ed);
    assert!(ed.minibuffer().is_none());
    assert_eq!(processes.spawned()[0].args.last().unwrap(), "240");

    // A candidate is taken by its start.
    ed.run_command("caffeinate", None);
    type_str(&mut ed, "until s");
    ret(&mut ed);
    assert_eq!(processes.spawned()[1].args, ["-d", "-i", "-w", &pid()]);
    assert!(ed
        .message()
        .unwrap()
        .starts_with("Replaced the running caffeinate."));
}

#[test]
fn running_again_replaces_the_one_running() {
    let (mut ed, processes) = editor();
    ran(&args(&mut ed, None, "2h"));
    ran(&args(&mut ed, None, "30m"));
    assert_eq!(processes.kills(), 1, "the first was killed");
    wait_for(&mut ed, "one left running", |_| processes.running() == 1);
    // The first one's end says nothing and leaves the second.
    for _ in 0..20 {
        ed.poll_background();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(ed.caffeinated().is_some());
    assert_eq!(
        ed.message(),
        Some(
            "Replaced the running caffeinate. Keeping the Mac awake for 0:30, until 10:30 \
             (caffeinate-stop)"
        )
    );
}

#[test]
fn stop_kills_it_and_status_says_what_runs() {
    let (mut ed, processes) = editor();
    ed.run_command("caffeinate-status", None);
    assert_eq!(
        ed.message(),
        Some("caffeinate is not running: the Mac may sleep")
    );
    ed.run_command("caffeinate-stop", None);
    assert_eq!(ed.message(), Some("caffeinate is not running"));

    ran(&args(&mut ed, None, "2h"));
    ed.run_command("caffeinate-status", None);
    assert_eq!(
        ed.message(),
        Some("The Mac is kept awake 2:00 more, until 12:00 (caffeinate-stop)")
    );
    ed.run_command("caffeinate-stop", None);
    assert_eq!(ed.message(), Some("The Mac may sleep again"));
    assert_eq!(ed.caffeinated(), None);
    assert_eq!(processes.kills(), 1);
    wait_for(&mut ed, "it ended", |_| processes.running() == 0);
}

#[test]
fn status_with_a_prefix_offers_to_stop() {
    let (mut ed, processes) = editor();
    ran(&args(&mut ed, None, "until stopped"));
    ed.run_command("caffeinate-status", Some(4));
    let mb = ed.minibuffer().expect("it asks");
    assert_eq!(
        mb.prompt(),
        "The Mac is kept awake until stopped. Stop it? (yes or no) "
    );
    type_str(&mut ed, "yes");
    ret(&mut ed);
    assert_eq!(ed.caffeinated(), None);
    assert_eq!(processes.kills(), 1);
}

#[test]
fn ending_by_itself_clears_it_and_says_the_mac_may_sleep() {
    let (mut ed, processes) = editor();
    ran(&args(&mut ed, None, "45s"));
    ed.set_message("something else");
    // `-t` ran out.
    processes.release();
    wait_for(&mut ed, "the end", |ed| ed.caffeinated().is_none());
    assert_eq!(ed.message(), Some("The Mac may sleep again"));
    assert_eq!(processes.kills(), 0);
}

#[test]
fn a_failure_is_said() {
    let (mut ed, processes) = editor();
    processes.program(CAFFEINATE_PROGRAM, |_| {
        FakeRun::fails(1, "caffeinate: invalid option\nusage: ...")
    });
    ran(&args(&mut ed, None, "1h"));
    wait_for(&mut ed, "the end", |ed| ed.caffeinated().is_none());
    assert_eq!(
        ed.message(),
        Some("caffeinate failed (exit 1: caffeinate: invalid option). The Mac may sleep again")
    );
}

#[test]
fn quitting_kills_it() {
    let (mut ed, processes) = editor();
    ran(&args(&mut ed, None, "until stopped"));
    assert_eq!(processes.running(), 1);
    drop(ed);
    assert_eq!(processes.kills(), 1);
    let start = Instant::now();
    while processes.running() > 0 {
        assert!(start.elapsed() < Duration::from_secs(20), "still running");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn no_other_program_is_run_as_caffeinate() {
    let (mut ed, processes) = editor();
    // The grant names the one path; a policy sees each start.
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    ed.set_process_policy(Some(Arc::new(
        move |request: &edom_core::ProcessRequest<'_>| {
            log.lock().unwrap().push((
                request.principal.to_string(),
                request.command.program.clone(),
            ));
            Ok(())
        },
    )));
    ran(&args(&mut ed, None, "1h"));
    assert_eq!(
        *seen.lock().unwrap(),
        [(
            "the core (caffeinate)".to_owned(),
            "/usr/bin/caffeinate".to_owned()
        )]
    );
    assert_eq!(processes.spawned().len(), 1);
}

#[test]
fn no_key_runs_it() {
    let (ed, _) = editor();
    for command in ["caffeinate", "caffeinate-stop", "caffeinate-status"] {
        assert!(ed.command(command).is_some(), "{command}");
        assert_eq!(ed.where_is(command), [], "{command}");
    }
}
