//! A buffer of one very long line (a minified file) in a window: drawn through a window of
//! the columns in view, never whole. Before, a 3.5 MB line made every frame's scene too
//! large for the GPU's largest buffer and nothing was drawn. Skipped, visibly, on a
//! machine with no usable GPU.

use petra::edom_protocol::Op;
use petra::{Editor, Frame, Renderer};

fn ink(frame: &Frame, x0: u32, y0: u32, x1: u32, y1: u32) -> usize {
    // The region's last pixel, on the empty second row, is the background.
    let background = frame.pixels[((y1 - 1) * frame.width + x1 - 1) as usize];
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            if frame.pixels[(y * frame.width + x) as usize] != background {
                n += 1;
            }
        }
    }
    n
}

// spec: core/text#R43, engine/rendering#R44, engine/rendering#R46
#[test]
fn a_window_on_one_four_megabyte_line_draws_it() {
    let mut renderer = match Renderer::try_new() {
        Ok(renderer) => renderer,
        Err(error) => {
            edom_test_support::skip(
                "gpu",
                &format!("a_window_on_one_four_megabyte_line: {error}"),
            );
            return;
        }
    };
    let mut editor = Editor::new();
    let buffer = editor.current_buffer();
    let unit = "<div class=\"x\">minified</div>";
    let line: String = unit.repeat(4 * 1024 * 1024 / unit.len() + 1);
    assert!(line.len() > 4_000_000);
    editor
        .apply_ops(
            buffer,
            &[Op::Insert {
                pos: 0,
                text: line.clone(),
            }],
            petra::edom_core::TxnSource::Lisp,
            None,
        )
        .unwrap();
    editor.set_point(buffer, 0).unwrap();
    let mut frame = Frame::new(800, 400);
    for _ in 0..2 {
        renderer
            .try_render(&editor, &mut frame)
            .expect("the frame is drawn");
        renderer.after_frame(&mut editor);
    }
    let cell = renderer.cell_size();
    assert!(
        ink(&frame, 0, 0, 800, cell.1 * 2) > 200,
        "the line's start is drawn"
    );
    let cursor = renderer.cursor_rect().expect("a cursor");
    assert!(cursor.x < cell.0 * 2, "{cursor:?}");

    // Deep into the line: the window scrolls there, and the text and cursor are drawn.
    editor.set_point(buffer, 2_000_000).unwrap();
    for _ in 0..2 {
        renderer
            .try_render(&editor, &mut frame)
            .expect("the frame is drawn");
        renderer.after_frame(&mut editor);
    }
    let cursor = renderer.cursor_rect().expect("a cursor");
    assert!(cursor.x < 800 && cursor.y < cell.1 * 2, "{cursor:?}");
    assert!(
        ink(&frame, 0, 0, 800, cell.1 * 2) > 200,
        "the line's middle is drawn"
    );
    // The scene is a window's worth of glyphs, far within the GPU's largest buffer.
    let bytes = renderer.scene_bytes();
    assert!(bytes < 16 * 1024 * 1024, "a scene of {bytes} bytes");

    // At its end.
    editor.set_point(buffer, line.chars().count()).unwrap();
    for _ in 0..2 {
        renderer
            .try_render(&editor, &mut frame)
            .expect("the frame is drawn");
        renderer.after_frame(&mut editor);
    }
    let cursor = renderer.cursor_rect().expect("a cursor");
    assert!(cursor.x < 800 && cursor.y < cell.1 * 2, "{cursor:?}");
    assert!(renderer.scene_bytes() < 16 * 1024 * 1024);
}

/// The same line in `visual-line-mode` (audit M10, EN-0023): drawn a row at a time from the
/// rows the buffer keeps, not copied and broken into rows whole at every frame. A frame
/// with nothing changed takes no longer than one of a short line's, give or take; the time
/// is printed, not asserted.
// spec: core/text#R44, engine/rendering#R45
#[test]
fn a_wrapped_window_on_one_four_megabyte_line_draws_the_rows_in_view() {
    let mut renderer = match Renderer::try_new() {
        Ok(renderer) => renderer,
        Err(error) => {
            edom_test_support::skip("gpu", &format!("a_wrapped_window_on_one_line: {error}"));
            return;
        }
    };
    let mut editor = Editor::new();
    let buffer = editor.current_buffer();
    let unit = "<div class=\"x\">minified</div> ";
    let line: String = unit.repeat(4 * 1024 * 1024 / unit.len() + 1);
    editor
        .apply_ops(
            buffer,
            &[Op::Insert {
                pos: 0,
                text: line.clone(),
            }],
            petra::edom_core::TxnSource::Lisp,
            None,
        )
        .unwrap();
    editor.set_visual_line_mode(buffer, true).unwrap();
    editor.set_point(buffer, 0).unwrap();
    let mut frame = Frame::new(800, 400);
    for _ in 0..2 {
        renderer
            .try_render(&editor, &mut frame)
            .expect("the frame is drawn");
        renderer.after_frame(&mut editor);
    }
    let cell = renderer.cell_size();
    assert!(
        ink(&frame, 0, 0, 800, cell.1 * 4) > 400,
        "the line's first rows are drawn"
    );
    let cursor = renderer.cursor_rect().expect("a cursor");
    assert!(cursor.x < cell.0 * 2 && cursor.y < cell.1, "{cursor:?}");

    // Deep into the line: the rows there, the cursor among them.
    editor.set_point(buffer, 2_000_000).unwrap();
    let mut times = Vec::new();
    for _ in 0..6 {
        let started = std::time::Instant::now();
        renderer
            .try_render(&editor, &mut frame)
            .expect("the frame is drawn");
        renderer.after_frame(&mut editor);
        times.push(started.elapsed());
    }
    let cursor = renderer.cursor_rect().expect("a cursor");
    assert!(cursor.x < 800 && cursor.y < 400, "{cursor:?}");
    assert!(renderer.scene_bytes() < 16 * 1024 * 1024);
    println!("a frame of a wrapped 4 MB line, point deep in it: {times:?}");
}
