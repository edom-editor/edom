//! A scripted run's film (`film`, `pace`, `caption`; spec/shell/film.md), driven through
//! `ScriptRun::advance` as the app's event loop drives it, with an engine and no window.
//! Skipped, visibly, on a machine with no usable GPU.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use edom_shell::film::{frame_name, read_png, MANIFEST};
use edom_shell::runner::ScriptRun;
use edom_shell::script::parse;
use petra::{Engine, Session};

fn engine(name: &str) -> Option<Engine> {
    match Engine::new(Session::headless(edom_dist::editor())) {
        Ok(mut engine) => {
            engine.resize(320, 200, 1.0);
            Some(engine)
        }
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("film")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Run `script` to its end as the event loop does, a pass every few milliseconds.
fn run_to_end(engine: &mut Engine, script: &str) -> ScriptRun {
    let mut run = ScriptRun::new(parse(script).expect("a script"));
    let until = Instant::now() + Duration::from_secs(30);
    while !run.finished && Instant::now() < until {
        run.advance(engine, None);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(run.finished, "the script ran to its end");
    run
}

/// The manifest's frames and durations, in seconds.
fn manifest(dir: &Path) -> Vec<(String, f64)> {
    let text = std::fs::read_to_string(dir.join(MANIFEST)).expect("a manifest");
    assert!(text.starts_with("ffconcat version 1.0\n"), "{text}");
    let mut frames = Vec::new();
    let mut lines = text.lines().skip(1).peekable();
    while let Some(line) = lines.next() {
        let name = line
            .strip_prefix("file '")
            .and_then(|l| l.strip_suffix('\''))
            .expect("a file line")
            .to_owned();
        match lines.peek().and_then(|l| l.strip_prefix("duration ")) {
            Some(seconds) => {
                frames.push((name, seconds.parse().unwrap()));
                lines.next();
            }
            None => assert_eq!(Some(&name), frames.last().map(|(n, _)| n), "the last again"),
        }
    }
    frames
}

// spec: shell/film#R1, shell/film#R2, shell/film#R4, shell/film#R8, shell/film#R9
#[test]
fn a_film_writes_a_frame_for_each_change_and_how_long_each_was_shown() {
    let Some(mut engine) = engine("a_film_writes_a_frame_for_each_change") else {
        return;
    };
    let dir = scratch("changes");
    let script = format!(
        "film {} 20\n\
         sleep 300\n\
         key i\n\
         type hello\n\
         sleep 300\n\
         caption A caption in the echo area\n\
         sleep 300\n",
        dir.display()
    );
    let run = run_to_end(&mut engine, &script);
    assert!(run.failure.is_none(), "{:?}", run.failure);
    let frames = manifest(&dir);
    // The first frame, the typed text (all at once: no pace) and the caption: at least
    // three pictures, and far fewer than the 18 or so frames taken.
    assert!(frames.len() >= 3, "{frames:?}");
    assert!(frames.len() <= 8, "repeats are written once: {frames:?}");
    for (index, (name, _)) in frames.iter().enumerate() {
        assert_eq!(*name, frame_name(index));
        let picture = read_png(&dir.join(name)).unwrap();
        assert_eq!((picture.width, picture.height), (320, 200));
    }
    let total: f64 = frames.iter().map(|(_, seconds)| seconds).sum();
    assert!(
        (0.8..3.0).contains(&total),
        "the frames last as long as the film ran: {total} s"
    );
    let first = read_png(&dir.join(frame_name(0))).unwrap();
    let last = read_png(&dir.join(&frames.last().unwrap().0)).unwrap();
    assert_ne!(first.pixels, last.pixels);
    assert!(
        engine
            .editor()
            .message()
            .is_some_and(|m| m.contains("A caption")),
        "{:?}",
        engine.editor().message()
    );
    assert!(
        !dir.join(".pages").exists(),
        "no web view's picture is left"
    );
}

// spec: shell/film#R7
#[test]
fn paced_keys_are_fed_one_at_a_time_each_after_a_pause() {
    let Some(mut engine) = engine("paced_keys_are_fed_one_at_a_time_each_after_a_pause") else {
        return;
    };
    let mut timed = Vec::new();
    let count = |engine: &Engine| engine.editor().text().matches(['a', 'b', 'c', 'd']).count();
    for _ in 0..2 {
        let mut run = ScriptRun::new(parse("key i\npace 40 60\ntype abcd\nkey ESC\n").unwrap());
        let base = count(&engine);
        let started = Instant::now();
        let mut seen: Vec<(usize, Duration)> = Vec::new();
        while !run.finished && started.elapsed() < Duration::from_secs(10) {
            run.advance(&mut engine, None);
            let typed = count(&engine) - base;
            if seen.last().map_or(0, |(n, _)| *n) != typed {
                seen.push((typed, started.elapsed()));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(run.finished);
        // One chord at a time, each at least the pace's least after the one before.
        let counts: Vec<usize> = seen.iter().map(|(n, _)| *n).collect();
        assert_eq!(counts, vec![1, 2, 3, 4], "{seen:?}");
        for pair in seen.windows(2) {
            assert!(
                pair[1].1 - pair[0].1 >= Duration::from_millis(40),
                "{seen:?}"
            );
        }
        // After the last chord the step waits a pause too: four pauses in all.
        assert!(started.elapsed() >= Duration::from_millis(160));
        timed.push(seen.len());
    }
    assert_eq!(timed, vec![4, 4]);
}
