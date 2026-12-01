//! Fonts, text scaling and themes end to end (decisions 0032 and 0033): what the editor
//! chooses, the engine draws, and the grid, windows and terminals follow. Skipped, visibly,
//! on a machine with no usable GPU.

use petra::edom_core::{Direction, Value};
use petra::edom_protocol::Op;
use petra::{Engine, Frame, Renderer, Session, Theme};

fn engine(name: &str) -> Option<Engine> {
    match Renderer::try_new() {
        Ok(renderer) => {
            let mut engine =
                Engine::with_renderer(Session::headless(edom_dist::editor()), renderer);
            engine.resize(600, 300, 1.0);
            Some(engine)
        }
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn run(engine: &mut Engine, command: &str, args: Vec<Value>) {
    let outcome = engine
        .editor_mut()
        .run_command_with_args(command, None, args);
    assert!(
        matches!(outcome, petra::edom_core::KeyOutcome::Ran { .. }),
        "{command}: {outcome:?}"
    );
}

/// Render until the editor knows every window's size.
fn settle(engine: &mut Engine, frame: &mut Frame) {
    for _ in 0..5 {
        engine.render_to_frame(frame).unwrap();
        if !engine.needs_redraw() {
            break;
        }
    }
}

fn text(engine: &mut Engine, text: &str) {
    let editor = engine.editor_mut();
    let buffer = editor.current_buffer();
    editor
        .apply_ops(
            buffer,
            &[Op::Insert {
                pos: 0,
                text: text.to_owned(),
            }],
            petra::edom_protocol::TxnSource::User,
            None,
        )
        .unwrap();
}

#[test]
fn the_frames_text_scale_grows_the_grid_and_everything_follows() {
    let Some(mut engine) = engine("the_frames_text_scale_grows_the_grid") else {
        return;
    };
    text(&mut engine, "fn main() {}\n");
    let mut frame = Frame::new(0, 0);
    settle(&mut engine, &mut frame);
    let cell = engine.renderer().cell_size();
    let terminal = engine.terminal_cell_size();
    let window = engine.renderer().window_frames()[0];
    let mode_line = engine.renderer().mode_line().unwrap().rect;
    run(&mut engine, "global-text-scale-increase", vec![]);
    run(&mut engine, "global-text-scale-increase", vec![]);
    assert!(engine.needs_redraw());
    settle(&mut engine, &mut frame);
    assert!((engine.renderer().font_size() - 14.0 * 1.44).abs() < 0.01);
    let bigger = engine.renderer().cell_size();
    assert!(
        bigger.0 > cell.0 && bigger.1 > cell.1,
        "{bigger:?} {cell:?}"
    );
    let terminal_bigger = engine.terminal_cell_size();
    assert!(terminal_bigger.1 > terminal.1, "terminals' cells follow");
    let now = engine.renderer().window_frames()[0];
    assert!(
        now.columns < window.columns && now.lines < window.lines,
        "{now:?}"
    );
    let view = engine.editor().window_view(now.window).unwrap();
    assert_eq!((view.lines, view.columns), (now.lines, now.columns));
    assert!(engine.renderer().mode_line().unwrap().rect.height > mode_line.height);
    run(&mut engine, "global-text-scale-reset", vec![]);
    settle(&mut engine, &mut frame);
    assert_eq!(engine.renderer().cell_size(), cell);
}

#[test]
fn a_buffers_text_scale_is_its_windows_alone() {
    let Some(mut engine) = engine("a_buffers_text_scale_is_its_windows_alone") else {
        return;
    };
    text(&mut engine, "left\n");
    let left = engine.editor().selected_window();
    let right = engine
        .editor_mut()
        .split_window(left, Direction::Right, None)
        .unwrap();
    let other = engine.editor_mut().create_buffer("other");
    engine.editor_mut().set_window_buffer(right, other).unwrap();
    let mut frame = Frame::new(0, 0);
    settle(&mut engine, &mut frame);
    let size = |engine: &Engine, window| {
        let frame = engine
            .renderer()
            .window_frames()
            .iter()
            .find(|f| f.window == window)
            .unwrap();
        (frame.lines, frame.columns)
    };
    let (left_before, right_before) = (size(&engine, left), size(&engine, right));
    let cell = engine.renderer().cell_size();
    run(&mut engine, "text-scale-increase", vec![]);
    run(&mut engine, "text-scale-increase", vec![]);
    settle(&mut engine, &mut frame);
    let (left_now, right_now) = (size(&engine, left), size(&engine, right));
    assert!(
        left_now.0 < left_before.0 && left_now.1 < left_before.1,
        "{left_now:?}"
    );
    assert_eq!(
        right_now, right_before,
        "the other buffer's window keeps its size"
    );
    // The editor wraps and scrolls the scaled window by its own size.
    let view = engine.editor().window_view(left).unwrap();
    assert_eq!((view.lines, view.columns), left_now);
    // The frame's cell, which the mode lines and the minibuffer use, is the same.
    assert_eq!(engine.renderer().cell_size(), cell);
    let cursor = engine.renderer().cursor_rect().unwrap();
    assert!(
        cursor.height > cell.1,
        "{cursor:?}: the cursor is the scaled line's"
    );
}

#[test]
fn set_font_draws_in_the_family_size_and_spacing_chosen() {
    let Some(mut engine) = engine("set_font_draws_in_the_family_size_and_spacing_chosen") else {
        return;
    };
    let mut frame = Frame::new(0, 0);
    settle(&mut engine, &mut frame);
    let cell = engine.renderer().cell_size();
    run(
        &mut engine,
        "set-font",
        vec![Value::Str("Menlo".into()), Value::Int(18)],
    );
    settle(&mut engine, &mut frame);
    assert_eq!(engine.renderer().font_size(), 18.0);
    let menlo = engine.renderer().cell_size();
    assert!(menlo.1 > cell.1, "{menlo:?} {cell:?}");
    run(&mut engine, "set-line-spacing", vec![Value::Int(4)]);
    settle(&mut engine, &mut frame);
    assert_eq!(engine.renderer().cell_size().1, menlo.1 + 4);
}

// spec: engine/faces-themes#R38
#[test]
fn the_engine_draws_the_theme_chosen_previewed_and_put_back() {
    let Some(mut engine) = engine("the_engine_draws_the_theme_chosen") else {
        return;
    };
    let mut frame = Frame::new(0, 0);
    settle(&mut engine, &mut frame);
    run(&mut engine, "theme-next", vec![]);
    assert!(engine.needs_redraw());
    settle(&mut engine, &mut frame);
    let ember = Theme::named("ember").unwrap();
    assert_eq!(engine.renderer().theme(), ember);
    let corner = frame.pixels[frame.width as usize - 1];
    assert_eq!(corner & 0x00FF_FFFF, ember.background);
    // The picker shows each candidate as it is selected, and C-g puts ember back.
    run(&mut engine, "load-theme", vec![]);
    run(&mut engine, "minibuffer-next-candidate", vec![]);
    settle(&mut engine, &mut frame);
    let previewed = engine.editor().theme();
    assert_ne!(previewed.name, "ember");
    assert_eq!(engine.renderer().theme().name(), previewed.name);
    run(&mut engine, "minibuffer-keyboard-quit", vec![]);
    settle(&mut engine, &mut frame);
    assert_eq!(engine.renderer().theme(), ember);
}
