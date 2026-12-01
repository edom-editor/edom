//! Clicks on the mode line and the row of workspaces through the engine's click entry
//! point, at the places the last frame drew the parts (decision 0022): each part runs its
//! command through the session, a click on another window's mode line selects that window
//! first, and the part under the pointer is highlighted. Skipped, visibly, on a machine
//! with no usable GPU.

use edom_example_config as example_config;

use std::sync::Arc;
use std::time::{Duration, Instant};

use petra::edom_core::{MemFs, MemNet, MemProcesses};
use petra::{Engine, Frame, KeySeq, ModeLinePart, Rect, Session};

const MAIN_RS: &str =
    "struct Editor;\nimpl Editor {\n    fn terminal_wheel(&self) {\n        let x = 1;\n    }\n}\n";

/// An engine with evil on, showing `src/main.rs` of a project `/home/me/proj` on a file
/// system in memory; no program can run.
fn engine(name: &str) -> Option<Engine> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_dir("/home/me/proj/.git");
    fs.add_file("/home/me/proj/src/main.rs", MAIN_RS);
    let mut session = Session::headless(edom_dist::editor());
    session.editor = example_config::editor();
    let editor = &mut session.editor;
    editor.set_fetcher(Arc::new(MemNet::new()));
    editor.set_file_system(fs);
    editor.set_process_runner(Arc::new(MemProcesses::new()));
    editor.set_evil(true);
    editor.open_file("src/main.rs").expect("the file opens");
    match Engine::new(session) {
        Ok(mut engine) => {
            engine.resize(900, 400, 1.0);
            Some(engine)
        }
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn keys(engine: &mut Engine, keys: &str, at: Instant) {
    let keys: KeySeq = keys.parse().expect("key syntax");
    for chord in keys.chords() {
        engine.key_at(*chord, at);
    }
}

/// Draw until nothing is due.
fn settle(engine: &mut Engine) {
    let mut frame = Frame::new(0, 0);
    for _ in 0..20 {
        engine.render_to_frame(&mut frame).expect("a frame");
        if !engine.needs_redraw() {
            return;
        }
    }
    panic!("the frames do not settle");
}

fn center(rect: Rect) -> (f32, f32) {
    (
        rect.x as f32 + rect.width as f32 / 2.0,
        rect.y as f32 + rect.height as f32 / 2.0,
    )
}

fn click(engine: &mut Engine, rect: Rect, at: Instant) {
    let (x, y) = center(rect);
    engine.click_at(x, y, at);
    settle(engine);
}

#[test]
fn a_click_on_another_windows_mode_line_selects_that_window_first() {
    let Some(mut engine) = engine("a_click_on_another_windows_mode_line_selects_that_window")
    else {
        return;
    };
    let t0 = Instant::now();
    keys(&mut engine, "C-w v", t0);
    settle(&mut engine);
    let [left, right] = [engine.editor().windows()[0], engine.editor().windows()[1]];
    assert_eq!(engine.editor().selected_window(), right);
    let mode = engine
        .renderer()
        .mode_line_parts(left)
        .into_iter()
        .filter(|(p, _)| *p == ModeLinePart::Mode)
        .map(|(_, rect)| rect)
        .max_by_key(|rect| rect.x)
        .expect("the left window's mode");
    click(&mut engine, mode, t0);
    assert_eq!(engine.editor().selected_window(), left);
    let message = engine.editor().help_text().unwrap_or_default();
    assert!(message.starts_with("Rust mode."), "{message}");
}

#[test]
fn the_row_of_workspaces_comes_for_a_moment_and_a_click_on_a_mark_goes_there() {
    let Some(mut engine) = engine("the_row_of_workspaces_comes_for_a_moment") else {
        return;
    };
    let t0 = Instant::now();
    settle(&mut engine);
    assert!(engine.renderer().workspace_marks().is_empty());
    let first = engine.editor().current_workspace();
    // A new workspace: the row shows both, the new one current, for a moment.
    keys(&mut engine, "s-L", t0);
    settle(&mut engine);
    let marks = engine.renderer().workspace_marks();
    assert_eq!(marks.len(), 2);
    assert!(marks[1].current);
    let due = engine.next_deadline().expect("the row goes");
    assert!(due > t0 && due <= t0 + Duration::from_secs(2), "{due:?}");
    // A click on the first mark goes there.
    let (x, y) = center(marks[0].rect);
    assert_eq!(
        engine.click_command_at(x, y),
        Some(("workspace-select".to_owned(), Some(1)))
    );
    assert!(engine.hover_at(x, y), "a mark is a thing to click");
    engine.click_at(x, y, t0 + Duration::from_millis(100));
    assert_eq!(engine.editor().current_workspace(), first);
    settle(&mut engine);
    assert!(engine.renderer().workspace_marks()[0].current);
    // When the moment is over it goes, and the echo line is left as it was.
    let due = engine.next_deadline().expect("the row goes");
    assert!(engine.tick(due));
    settle(&mut engine);
    assert!(engine.renderer().workspace_marks().is_empty());
    assert_eq!(engine.next_deadline(), None);
    assert!(engine.renderer().echo_rect().is_some());
}
