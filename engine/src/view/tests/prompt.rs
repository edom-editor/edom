//! CPU-side tests of the prompt drawing and of reading only the visible lines of a buffer.

use std::time::{Duration, Instant};

use edom_core::{AfterPrompt, Candidate, Op, Prompt, TxnSource};

use super::*;

/// The candidate rows the tests that count them set (the default is a share, decision 0047).
pub(crate) const MAX_CANDIDATE_ROWS: usize = 10;

/// A prompt over `n` candidates named `candidate-<i>`, each with an annotation.
pub(crate) fn numbered_prompt(n: usize) -> Prompt {
    let candidates = (0..n)
        .map(|i| Candidate::annotated(format!("candidate-{i}"), format!("note {i}")))
        .collect();
    Prompt::call("Pick: ", |_, _| Ok(AfterPrompt::Done)).candidates(candidates)
}

/// An editor whose buffer holds `lines` lines, made in one batch, with point at the start.
fn editor_with_lines(lines: usize) -> Editor {
    let mut editor = Editor::new();
    let text: String = (0..lines).map(|i| format!("line number {i}\n")).collect();
    let insert = Op::Insert { pos: 0, text };
    editor
        .apply_ops(1, &[insert], TxnSource::Native, None)
        .unwrap();
    editor.set_point(1, 0).unwrap();
    editor
}

fn rects(view: &View) -> PromptRects {
    view.prompt_rects().expect("a prompt was drawn").clone()
}

// spec: engine/rendering#R14
#[test]
fn candidates_are_rows_above_the_prompt_line() {
    let mut view = View::new(1.0);
    let (_, line_h) = cell(&view);
    let mut editor = editor_with("main text");
    editor.set_candidate_rows(edom_core::RowLimit::Rows(MAX_CANDIDATE_ROWS));
    build(&mut view, &editor, 400, 400);
    assert!(view.prompt_rects().is_none());
    let main_cursor = view.cursor_rect().unwrap();
    let rows_before = view.visible_rows();

    editor.prompt(numbered_prompt(30)).unwrap();
    build(&mut view, &editor, 400, 400);
    let echo = view.echo_rect().unwrap();
    let drawn = rects(&view);
    assert_eq!(drawn.rows.len(), MAX_CANDIDATE_ROWS);
    assert_eq!((drawn.first, drawn.selected), (0, Some(0)));
    // Full-width rows, stacked, ending where the prompt line starts.
    for (i, row) in drawn.rows.iter().enumerate() {
        assert_eq!((row.x, row.width, row.height), (0, 400, line_h), "row {i}");
        let below = drawn.rows.get(i + 1).map_or(echo.y, |next| next.y);
        assert_eq!(row.y + row.height, below, "row {i}");
    }
    // The text area gave up exactly those rows.
    assert_eq!(view.visible_rows(), rows_before - MAX_CANDIDATE_ROWS);

    // The active cursor is in the prompt line, after the count and the prompt string.
    let cursor = view.cursor_rect().unwrap();
    assert!(cursor.y >= echo.y && cursor.y + cursor.height <= echo.y + echo.height);
    let prefix = "1/30 Pick: ".len() as f32 * view.metrics().cell_w;
    assert!(
        (cursor.x as f32 - (view.pad() + prefix)).abs() <= 2.0,
        "{cursor:?}"
    );
    // The buffer's cursor stays where it was, drawn hollow.
    assert_eq!(drawn.inactive_cursor, Some(main_cursor));

    // Closing the prompt gives the rows and the cursor back.
    editor.abort_prompt();
    build(&mut view, &editor, 400, 400);
    assert!(view.prompt_rects().is_none());
    assert_eq!(view.cursor_rect(), Some(main_cursor));
    assert_eq!(view.visible_rows(), rows_before);
}

#[test]
fn the_prompt_line_shows_the_count_the_prompt_and_the_input() {
    let mut editor = Editor::new();
    editor.prompt(numbered_prompt(3)).unwrap();
    let prefix = |editor: &Editor| prompt_prefix(editor.minibuffer().unwrap());
    assert_eq!(prefix(&editor), "1/3 Pick: ");
    keys(&mut editor, "C-n");
    assert_eq!(prefix(&editor), "2/3 Pick: ");
    type_text(&mut editor, "-2");
    assert_eq!(prefix(&editor), "1/1 Pick: ");
    type_text(&mut editor, "x");
    assert_eq!(prefix(&editor), "*/0 Pick: ");
    editor.abort_prompt();
    // A prompt that completes nothing has no count.
    editor
        .prompt(Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done)))
        .unwrap();
    assert_eq!(prefix(&editor), "Name: ");
}

#[test]
fn a_picker_shows_how_many_match_of_how_many_and_whether_more_are_coming() {
    use edom_core::{FakeRun, MemFs, MemProcesses};
    use std::sync::Arc;

    let fs = Arc::new(MemFs::new());
    fs.add_dir("/proj/.git");
    fs.set_current_dir("/proj");
    let processes = Arc::new(MemProcesses::new());
    processes.program("rg", |_| FakeRun::prints("a.rs\nb.rs\nc.md\n").held());
    let mut editor = Editor::new();
    editor.set_file_system(fs);
    editor.set_process_runner(processes.clone());
    let prefix = |editor: &Editor| prompt_prefix(editor.minibuffer().unwrap());
    let wait = |editor: &mut Editor, done: &dyn Fn(&Editor) -> bool| {
        let started = Instant::now();
        while !done(editor) {
            assert!(started.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(1));
            editor.poll_background();
        }
    };

    editor.find_project_file("/proj").unwrap();
    // Nothing has arrived: no rows yet.
    let mut view = View::new(1.0);
    build(&mut view, &editor, 400, 400);
    let text_rows = view.visible_rows();
    assert!(rects(&view).rows.is_empty());
    wait(&mut editor, &|editor| {
        editor.minibuffer().unwrap().matches().len() == 3
    });
    assert_eq!(prefix(&editor), "1/3… Find file in proj: ", "rg is running");
    build(&mut view, &editor, 400, 400);
    assert_eq!(rects(&view).rows.len(), 3);
    assert_eq!(
        view.visible_rows(),
        text_rows - 3,
        "the list grows to its matches"
    );
    type_text(&mut editor, "rs");
    wait(&mut editor, &|editor| {
        editor.minibuffer().unwrap().matches().len() == 2
    });
    assert_eq!(prefix(&editor), "1/2 of 3… Find file in proj: ");
    processes.release();
    wait(&mut editor, &Editor::picker_settled);
    assert_eq!(prefix(&editor), "1/2 of 3 Find file in proj: ");
    type_text(&mut editor, "x");
    wait(&mut editor, &Editor::picker_settled);
    assert_eq!(prefix(&editor), "*/0 of 3 Find file in proj: ");
    build(&mut view, &editor, 400, 400);
    assert_eq!(view.visible_rows(), text_rows, "and shrinks to nothing");
    editor.abort_prompt();
}

#[test]
fn the_prompt_cursor_follows_the_input_and_the_evil_state() {
    let mut view = View::new(1.0);
    let (cell_w, _) = cell(&view);
    let mut editor = evil_editor_with("abc");
    editor.prompt(numbered_prompt(3)).unwrap();
    build(&mut view, &editor, 400, 300);
    let empty = view.cursor_rect().unwrap();
    assert_eq!(empty.width, 2, "a bar in insert state");

    type_text(&mut editor, "can");
    build(&mut view, &editor, 400, 300);
    let typed = view.cursor_rect().unwrap();
    assert!(typed.x.abs_diff(empty.x + 3 * cell_w) <= 2, "{typed:?}");
    assert_eq!((typed.y, typed.width), (empty.y, 2));

    // Normal state: a block on the last character.
    keys(&mut editor, "ESC");
    build(&mut view, &editor, 400, 300);
    let block = view.cursor_rect().unwrap();
    assert!(block.width.abs_diff(cell_w) <= 1, "{block:?}");
    assert!(block.x.abs_diff(empty.x + 2 * cell_w) <= 2, "{block:?}");
    keys(&mut editor, "0");
    build(&mut view, &editor, 400, 300);
    assert!(view.cursor_rect().unwrap().x.abs_diff(empty.x) <= 1);

    // The buffer's own cursor does not move with any of this.
    let inactive = rects(&view).inactive_cursor.unwrap();
    assert_eq!(
        (inactive.x, inactive.y),
        (view.pad() as u32, view.pad() as u32)
    );
}

#[test]
fn the_candidate_rows_scroll_with_the_selection() {
    let mut view = View::new(1.0);
    let mut editor = Editor::new();
    editor.set_candidate_rows(edom_core::RowLimit::Rows(MAX_CANDIDATE_ROWS));
    editor.prompt(numbered_prompt(30)).unwrap();
    let mut draw = |editor: &Editor| {
        build(&mut view, editor, 400, 400);
        let drawn = rects(&view);
        (drawn.first, drawn.selected, drawn.rows.len())
    };
    assert_eq!(draw(&editor), (0, Some(0), 10));
    // Moving within the rows shown does not scroll.
    keys(&mut editor, "C-n C-n C-n");
    assert_eq!(draw(&editor), (0, Some(3), 10));
    for _ in 0..9 {
        keys(&mut editor, "C-n");
    }
    assert_eq!(
        draw(&editor),
        (3, Some(9), 10),
        "the selection stays on the last row"
    );
    keys(&mut editor, "C-p");
    assert_eq!(
        draw(&editor),
        (3, Some(8), 10),
        "and moving back does not scroll"
    );
    for _ in 0..9 {
        keys(&mut editor, "C-p");
    }
    assert_eq!(draw(&editor), (2, Some(0), 10));
    // Wrapping to the last candidate shows the end of the list; wrapping back, the start.
    keys(&mut editor, "C-p C-p");
    assert_eq!(draw(&editor), (0, Some(0), 10));
    keys(&mut editor, "C-p");
    assert_eq!(
        draw(&editor),
        (0, None, 10),
        "the input is selected: no row is"
    );
    keys(&mut editor, "C-p");
    assert_eq!(draw(&editor), (20, Some(9), 10), "the last match");
    keys(&mut editor, "C-n");
    assert_eq!(draw(&editor), (20, None, 10));
    keys(&mut editor, "C-n");
    assert_eq!(draw(&editor), (0, Some(0), 10));

    // Typing narrows the list; the rows shown are the matches there are.
    keys(&mut editor, "C-n C-n");
    type_text(&mut editor, "-2");
    assert_eq!(
        draw(&editor),
        (0, Some(0), 10),
        "11 matches: 2 and 20 to 29"
    );
    type_text(&mut editor, "5");
    assert_eq!(draw(&editor), (0, Some(0), 1));
    type_text(&mut editor, "x");
    assert_eq!(draw(&editor), (0, None, 0));

    // A new prompt starts at the top again.
    editor.abort_prompt();
    editor.prompt(numbered_prompt(30)).unwrap();
    keys(&mut editor, "C-p C-p");
    assert_eq!(draw(&editor), (20, Some(9), 10));
    editor.abort_prompt();
    editor.prompt(numbered_prompt(30)).unwrap();
    assert_eq!(draw(&editor), (0, Some(0), 10));
}

// spec: engine/rendering#R15
#[test]
fn the_list_shrinks_to_its_matches_and_the_limit_is_only_a_maximum() {
    // The default limit, 40% of the text area: well above the matches of the first cases.
    let mut view = View::new(1.0);
    let mut editor = editor_with("text");
    build(&mut view, &editor, 400, 800);
    let without = view.visible_rows();
    // The limit, as a long list shows it.
    editor.prompt(numbered_prompt(500)).unwrap();
    build(&mut view, &editor, 400, 800);
    let cap = rects(&view).rows.len();
    assert!(cap > 4 && cap < 100, "{cap}");
    editor.abort_prompt();

    // No candidates at all: no rows, the text area as without a prompt.
    editor
        .prompt(Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done)))
        .unwrap();
    build(&mut view, &editor, 400, 800);
    assert_eq!(rects(&view).rows, []);
    assert_eq!(view.visible_rows(), without);
    editor.abort_prompt();

    // Two candidates: two rows, not the limit's.
    editor.prompt(numbered_prompt(2)).unwrap();
    build(&mut view, &editor, 400, 800);
    assert_eq!(rects(&view).rows.len(), 2);
    assert_eq!(view.visible_rows(), without - 2);
    // Typing narrows the list to one row, then none.
    type_text(&mut editor, "-1");
    build(&mut view, &editor, 400, 800);
    assert_eq!(rects(&view).rows.len(), 1);
    assert_eq!(view.visible_rows(), without - 1);
    type_text(&mut editor, "zz");
    build(&mut view, &editor, 400, 800);
    assert_eq!(rects(&view).rows, [], "no match takes no row");
    assert_eq!(view.visible_rows(), without);
    assert!(view.cursor_rect().unwrap().y >= view.echo_rect().unwrap().y);
    editor.abort_prompt();

    // More candidates than the limit: the limit.
    editor.prompt(numbered_prompt(cap * 3)).unwrap();
    build(&mut view, &editor, 400, 800);
    assert_eq!(rects(&view).rows.len(), cap);
    assert_eq!(view.visible_rows(), without - cap);
    // Narrowed below the limit, it shrinks: `candidate-7`, `-17`, `-27`, ...
    type_text(&mut editor, "-7");
    build(&mut view, &editor, 400, 800);
    let narrowed = editor.minibuffer().unwrap().matches().len();
    assert!(narrowed < cap, "{narrowed}");
    assert_eq!(rects(&view).rows.len(), narrowed);
    assert_eq!(view.visible_rows(), without - narrowed);
}

// spec: engine/rendering#R15
#[test]
fn a_short_frame_keeps_a_text_row_and_tiny_frames_do_not_panic() {
    let mut view = View::new(1.0);
    let (_, line_h) = cell(&view);
    let mut editor = editor_with("one\ntwo");
    editor.prompt(numbered_prompt(30)).unwrap();
    type_text(&mut editor, "日本語 e\u{301}");
    // Room for the prompt line, the mode line (taller than a row), and three rows for the
    // text when nothing matches.
    let mode_h = crate::chrome::mode_line_height(line_h as f32) as u32;
    let height = view.pad() as u32 * 2 + 4 * line_h + mode_h;
    build(&mut view, &editor, 300, height);
    assert_eq!(view.visible_rows(), 3);
    assert!(view.mode_line().is_some());
    // With matches, two candidates and one row of text.
    keys(&mut editor, "DEL DEL DEL DEL DEL DEL");
    build(&mut view, &editor, 300, height);
    assert_eq!(rects(&view).rows.len(), 2);
    assert_eq!(view.visible_rows(), 1);
    for scale in [1.0, 2.0] {
        let mut view = View::new(scale);
        for (width, height) in [
            (0, 0),
            (0, 10),
            (10, 0),
            (1, 1),
            (2, 3),
            (7, 5),
            (3, 200),
            (40, 30),
        ] {
            build(&mut view, &editor, width, height);
        }
    }
}

// spec: engine/rendering#R52
#[test]
fn long_and_multi_line_input_keeps_the_cursor_in_the_frame() {
    let mut view = View::new(1.0);
    let mut editor = Editor::new();
    editor
        .prompt(Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done)))
        .unwrap();
    type_text(&mut editor, &"long input ".repeat(30));
    build(&mut view, &editor, 200, 100);
    let cursor = view.cursor_rect().expect("cursor visible");
    assert!(cursor.x + cursor.width <= 200, "{cursor:?}");
    assert!(cursor.x > 100, "{cursor:?}");
    keys(&mut editor, "C-a");
    build(&mut view, &editor, 200, 100);
    assert!(view.cursor_rect().unwrap().x < 100);

    // A line break in the input (yanked text) is shown as a character on the one line.
    editor.abort_prompt();
    type_text(&mut editor, "a\nb");
    keys(&mut editor, "C-p C-a C-k C-k C-k");
    editor
        .prompt(Prompt::call("Name: ", |_, _| Ok(AfterPrompt::Done)))
        .unwrap();
    keys(&mut editor, "C-y");
    let id = editor.minibuffer_buffer().unwrap();
    assert_eq!(editor.buffer(id).unwrap().text(), "a\nb");
    build(&mut view, &editor, 200, 100);
    let echo = view.echo_rect().unwrap();
    let cursor = view.cursor_rect().expect("cursor visible");
    assert!(cursor.y >= echo.y, "{cursor:?} {echo:?}");
    // After the prompt and three characters, of which the line break is one.
    let cell_w = view.metrics().cell_w;
    let prompt_end = view.pad() + "Name: ".len() as f32 * cell_w;
    assert!(cursor.x as f32 > prompt_end + 2.5 * cell_w, "{cursor:?}");
}

// spec: engine/rendering#R52
#[test]
fn a_message_and_pending_keys_show_after_the_input() {
    let mut view = View::new(1.0);
    let mut editor = Editor::new();
    editor
        .prompt(numbered_prompt(3).require_match(true))
        .unwrap();
    type_text(&mut editor, "zz");
    let plain = build(&mut view, &editor, 400, 200);
    let cursor = view.cursor_rect().unwrap();
    keys(&mut editor, "RET");
    assert_eq!(editor.message(), Some("No match"));
    let noted = build(&mut view, &editor, 400, 200);
    assert!(
        noted.encoding().resources.glyph_runs.len() >= plain.encoding().resources.glyph_runs.len()
    );
    // The note does not move the cursor.
    assert_eq!(view.cursor_rect().unwrap().x, cursor.x);
}

#[test]
fn only_the_candidate_rows_shown_are_laid_out() {
    let mut view = View::new(1.0);
    let mut editor = editor_with("one\ntwo");
    editor.set_candidate_rows(edom_core::RowLimit::Rows(MAX_CANDIDATE_ROWS));
    build(&mut view, &editor, 400, 400);
    view.take_stats();
    editor.prompt(numbered_prompt(5000)).unwrap();
    build(&mut view, &editor, 400, 400);
    // Of 5000 candidates only ten rows exist: ten texts and ten annotations, plus the
    // prompt, the note and what changes in the mode line.
    let rows = MAX_CANDIDATE_ROWS as u64;
    let stats = view.take_stats();
    assert!(
        stats.layout.inline_shaped <= 2 * rows + 5,
        "{} texts shaped",
        stats.layout.inline_shaped
    );
    assert!(
        stats.restyled <= 2 * rows + 6,
        "{} restyled",
        stats.restyled
    );
    build(&mut view, &editor, 400, 400);
    assert_eq!(
        view.take_stats(),
        crate::FrameStats::default(),
        "nothing changed: nothing is done"
    );
    // Moving the selection inside the rows shown: the two rows that swap the highlight
    // (two cells each) are restyled and their text drawn again, and the prompt's count
    // changes. No row is rebuilt.
    keys(&mut editor, "C-n");
    build(&mut view, &editor, 400, 400);
    let stats = view.take_stats();
    assert_eq!(stats.restyled, 4);
    assert_eq!(stats.layout.inline_shaped, 5);
    // Scrolling by one row: the row that scrolled out moves to the other end and takes the
    // new candidate; the rows that stay keep their boxes and their shaped text.
    for _ in 0..8 {
        keys(&mut editor, "C-n");
        build(&mut view, &editor, 400, 400);
    }
    view.take_stats();
    assert_eq!(view.prompt_rects().unwrap().first, 0);
    keys(&mut editor, "C-n");
    build(&mut view, &editor, 400, 400);
    assert_eq!(view.prompt_rects().unwrap().first, 1);
    let stats = view.take_stats();
    assert!(
        stats.layout.inline_shaped <= 7,
        "{} texts shaped for a scroll by one row",
        stats.layout.inline_shaped
    );
    assert!(stats.restyled <= 6, "{} restyled", stats.restyled);
}

// spec: engine/rendering#R9
#[test]
fn a_huge_buffer_shapes_only_its_visible_lines() {
    let mut view = View::new(1.0);
    let mut editor = editor_with_lines(100_000);
    let len = editor.buffer(1).unwrap().len_chars();
    build(&mut view, &editor, 400, 200);
    let rows = view.visible_rows() as u64;
    assert!(rows >= 5);
    let shaped = view.take_shaped();
    // Only the leaf shapes buffer lines; the mode line is not made of them.
    assert!(shaped <= rows + 1, "{shaped} lines shaped for {rows} rows");

    // The same in the middle and at the end, where everything before is skipped by line
    // index and not read.
    for point in [len / 2, len] {
        editor.set_point(1, point).unwrap();
        build(&mut view, &editor, 400, 200);
        let shaped = view.take_shaped();
        assert!(shaped <= rows + 1, "{shaped} lines shaped at {point}");
        assert!(view.cursor_rect().is_some());
        assert!(view.top_line() > 0);
    }
    assert_eq!(view.top_line() + view.visible_rows(), 100_001);

    // An evil selection over the whole buffer highlights only the rows shown.
    editor.set_evil(true);
    keys(&mut editor, "g g V G");
    build(&mut view, &editor, 400, 200);
    assert_eq!(view.selection_rects().len() as u64, rows);
    assert!(view.take_shaped() <= rows + 1);
}

/// Median time of `n` warm scene builds.
fn median_build(view: &mut View, editor: &Editor, n: usize) -> Duration {
    let mut scene = Scene::new();
    view.build(editor, 800, 600, &mut scene);
    let mut times: Vec<Duration> = (0..n)
        .map(|_| {
            let start = Instant::now();
            view.build(editor, 800, 600, &mut scene);
            start.elapsed()
        })
        .collect();
    times.sort();
    times[n / 2]
}

/// What a keystroke costs in a 100,000-line buffer, and what starting up costs. Prints
/// medians. Run with
/// `cargo test --release -p petra --lib -- --ignored --nocapture keystroke_cost`.
#[test]
#[ignore = "timing, not a correctness check"]
fn keystroke_cost_in_a_large_buffer() {
    let median = |mut times: Vec<Duration>| {
        times.sort();
        times[times.len() / 2]
    };
    // Start-up: the view (font discovery, Stylo, the built-in sheet), then the first frame
    // (first style of the chrome, boxes, layout, shaping what is visible).
    let mut startups = Vec::new();
    let mut first_frames = Vec::new();
    for _ in 0..5 {
        let editor = editor_with("hello");
        let start = Instant::now();
        let mut view = View::new(1.0);
        startups.push(start.elapsed());
        let mut scene = Scene::new();
        let start = Instant::now();
        view.build(&editor, 1000, 1042, &mut scene);
        first_frames.push(start.elapsed());
    }
    println!(
        "start-up: View::new first {:?}, median {:?}; first frame first {:?}, median {:?}",
        startups[0],
        median(startups.clone()),
        first_frames[0],
        median(first_frames.clone())
    );

    let mut view = View::new(1.0);
    let mut editor = editor_with_lines(100_000);
    let len = editor.buffer(1).unwrap().len_chars();
    editor.set_point(1, len / 2).unwrap();
    let mut scene = Scene::new();
    view.build(&editor, 1000, 1042, &mut scene);
    view.take_stats();
    let rows = view.visible_rows();

    // Typing: 40 characters to a line, then the next line, as the spike did.
    let (mut edits, mut builds) = (Vec::new(), Vec::new());
    let mut stats = crate::FrameStats::default();
    let keys = 2000;
    for i in 0..keys {
        if i % 40 == 39 {
            editor.handle_key("C-n".parse().unwrap());
        }
        let start = Instant::now();
        editor.handle_key(KeyChord::char('x'));
        edits.push(start.elapsed());
        let start = Instant::now();
        view.build(&editor, 1000, 1042, &mut scene);
        builds.push(start.elapsed());
        let frame = view.take_stats();
        stats.restyled += frame.restyled;
        stats.lines_shaped += frame.lines_shaped;
        stats.layout.boxes_built += frame.layout.boxes_built;
        stats.layout.inline_shaped += frame.layout.inline_shaped;
        stats.layout.measured += frame.layout.measured;
        stats.layout.layouts += frame.layout.layouts;
    }
    let per = |n: u64| n as f64 / keys as f64;
    println!(
        "typing in 100,000 lines, {rows} rows in view, {keys} keys: edit median {:?}, scene \
         build median {:?} (min {:?})",
        median(edits),
        median(builds.clone()),
        builds.iter().min().unwrap()
    );
    println!(
        "  per key: {} restyled, {} boxes built, {} inline texts shaped, {} measured, {} \
         layout passes, {} lines shaped",
        per(stats.restyled),
        per(stats.layout.boxes_built),
        per(stats.layout.inline_shaped),
        per(stats.layout.measured),
        per(stats.layout.layouts),
        per(stats.lines_shaped)
    );
    // The same frame again and again: what a frame costs when nothing changed at all.
    println!(
        "  unchanged frame: scene build median {:?}",
        median_build(&mut view, &editor, 500)
    );
    // The style and layout share: a frame in which only a chrome text changes.
    let mut chrome_only = Vec::new();
    for i in 0..500 {
        editor.set_message(format!("message {i}"));
        let start = Instant::now();
        view.build(&editor, 1000, 1042, &mut scene);
        chrome_only.push(start.elapsed());
    }
    println!(
        "  echo text changes: scene build median {:?} (the difference to the unchanged frame \
         is the style and layout engines' share)",
        median(chrome_only)
    );
}

/// Scene build time must not grow with the buffer. Run with
/// `cargo test -p petra --lib -- --ignored --nocapture scene_build_time`.
#[test]
#[ignore = "timing, not a correctness check"]
fn scene_build_time_does_not_grow_with_the_buffer() {
    let mut view = View::new(1.0);
    let mut results = Vec::new();
    for lines in [1_000, 100_000, 1_000_000] {
        let mut editor = editor_with_lines(lines);
        let buffer = editor.buffer(1).unwrap();
        let len = buffer.len_chars();
        let start = Instant::now();
        let copy = buffer.text();
        let copy_time = start.elapsed();
        assert_eq!(copy.len(), len);
        editor.set_point(1, len / 2).unwrap();
        let build_time = median_build(&mut view, &editor, 200);
        println!(
            "{lines:>9} lines ({len:>9} chars): scene build {build_time:?} (median of 200), \
             copying the text once {copy_time:?}"
        );
        results.push(build_time);
    }
    let (small, large) = (results[0], results[2]);
    assert!(
        large < small * 3 + Duration::from_micros(200),
        "1M lines: {large:?}, 1k lines: {small:?}"
    );
}

// spec: engine/rendering#R15
#[test]
fn candidates_take_a_share_of_the_text_area_or_a_number_of_rows() {
    let rows_at = |height: u32, limit: Option<edom_core::RowLimit>| {
        let mut view = View::new(1.0);
        let mut editor = editor_with("main text");
        if let Some(limit) = limit {
            editor.set_candidate_rows(limit);
        }
        editor.prompt(numbered_prompt(500)).unwrap();
        build(&mut view, &editor, 600, height);
        let (_, line_h) = cell(&view);
        (rects(&view).rows.len(), line_h)
    };
    // 40% by default: a tall frame shows more than the ten rows there used to be.
    let (tall, line_h) = rows_at(1400, None);
    let (short, _) = rows_at(500, None);
    let room = 1400 / line_h as usize;
    assert!(tall > 10 && tall > short, "{tall} {short}");
    assert!(
        tall <= room * 40 / 100 && tall + 3 >= room * 40 / 100,
        "{tall} of {room}"
    );
    // Never fewer than four on a small frame that has room for them.
    assert!(short >= edom_core::MIN_LIST_ROWS);
    // A number of rows is that many.
    assert_eq!(rows_at(1400, Some(edom_core::RowLimit::Rows(15))).0, 15);
    let fifth = rows_at(1400, Some(edom_core::RowLimit::Percent(20))).0;
    assert!(
        fifth <= room * 20 / 100 && fifth + 2 >= room * 20 / 100,
        "{fifth}"
    );
}

fn set(editor: &mut Editor, name: &str, value: &str) {
    let value = edom_core::Value::Str(value.to_owned());
    editor.set_setting(name, value).unwrap();
}

// spec: engine/faces-themes#R89
#[test]
fn a_prompt_over_the_windows_leaves_them_in_place() {
    let mut view = View::new(1.0);
    let mut editor = editor_with("one\ntwo\n");
    build(&mut view, &editor, 900, 600);
    let frame = view.window_frames()[0];
    let echo = view.echo_rect().unwrap();
    keys(&mut editor, "M-x");
    build(&mut view, &editor, 900, 600);
    assert!(
        view.window_frames()[0].rect.height < frame.rect.height,
        "bottom: the windows make room"
    );
    let mode = frame.mode_line.unwrap();
    for at in ["above", "center", "top", "side"] {
        set(&mut editor, "prompt-placement", at);
        build(&mut view, &editor, 900, 600);
        let now = view.window_frames()[0];
        assert_eq!(
            (now.rect, now.mode_line),
            (frame.rect, frame.mode_line),
            "{at}"
        );
        let rows = rects(&view).rows;
        assert!(rows.len() > 3, "{at}: {rows:?}");
        let (first, last) = (rows[0], rows[rows.len() - 1]);
        assert!(last.y + last.height <= mode.y, "{at}: {last:?} {mode:?}");
        let input = view.echo_rect().unwrap();
        match at {
            "above" => assert_eq!(input, echo),
            _ => assert!(input.y < first.y && input.x == first.x, "{at}: {input:?}"),
        }
        match at {
            "center" | "top" => assert!(first.x > 0 && first.x + first.width < 900, "{first:?}"),
            "side" => assert!(first.x >= 450),
            _ => {}
        }
        // A click there is the list's, not the text's under it.
        let (x, y) = (first.x as f32 + 40.0, first.y as f32 + 4.0);
        assert!(
            matches!(view.hit(&editor, x, y), Some(Hit::Chrome { .. })),
            "{at}"
        );
        assert!(view.cursor_rect().is_some(), "{at}: the input's cursor");
    }
    // Fewer matches: the box keeps its top edge, and the input its place.
    set(&mut editor, "prompt-placement", "center");
    build(&mut view, &editor, 900, 600);
    let input = view.echo_rect().unwrap();
    keys(&mut editor, "f o r w a r d - c h");
    build(&mut view, &editor, 900, 600);
    assert_eq!(view.echo_rect().unwrap(), input);
    // Closed, everything is back at the bottom.
    keys(&mut editor, "C-g");
    build(&mut view, &editor, 900, 600);
    assert_eq!(view.echo_rect().unwrap(), echo);
    assert_eq!(view.window_frames()[0].rect, frame.rect);
    assert!(view.chrome.float().is_none());
}

/// The box grows to hold its rows, and where the frame is too narrow both columns are cut
/// with an ellipsis, neither pushed out of view.
// spec: engine/faces-themes#R89
#[test]
fn a_prompts_box_grows_to_its_rows_and_cuts_what_does_not_fit() {
    let mut view = View::new(1.0);
    let mut editor = editor_with("one\n");
    set(&mut editor, "prompt-placement", "center");
    let (title, album) = ("t".repeat(90), format!("{}  3:45", "a".repeat(40)));
    let songs = vec![
        Candidate::annotated(title.clone(), album.clone()),
        Candidate::annotated("夜に駆ける", "short"),
    ];
    let prompt = Prompt::call("Play: ", |_, _| Ok(AfterPrompt::Done)).candidates(songs);
    editor.prompt(prompt).unwrap();
    let cell_w = view.metrics().cell_w;
    build(&mut view, &editor, (200.0 * cell_w) as u32, 600);
    let wide = rects(&view).rows[0];
    assert!(wide.width as f32 > 137.0 * cell_w, "{wide:?}");
    assert_eq!(view.row_texts()[0].0, title);
    assert_eq!(view.chrome.annotation_texts()[0], album);
    // Fewer, shorter matches leave it as wide.
    keys(&mut editor, "s h o r t");
    build(&mut view, &editor, (200.0 * cell_w) as u32, 600);
    assert_eq!(
        view.chrome
            .float()
            .map(|f| view.chrome_rect(f).unwrap().width > wide.width - 9),
        Some(true)
    );
    keys(&mut editor, "DEL DEL DEL DEL DEL");
    build(&mut view, &editor, (100.0 * cell_w) as u32, 600);
    let row = rects(&view).rows[0];
    let (text, note) = (&view.row_texts()[0].0, &view.chrome.annotation_texts()[0]);
    assert!(text.ends_with('…') && note.ends_with('…'), "{text} {note}");
    let used = (text.chars().count() + note.chars().count() + 2) as f32 * cell_w;
    assert!(used <= row.width as f32, "{used} {row:?}");
    assert!(note.chars().count() >= 30, "{note}");
}

// spec: engine/faces-themes#R88, engine/faces-themes#R89
#[test]
fn the_workspaces_are_shown_over_the_windows_or_always_at_the_top() {
    let mut view = View::new(1.0);
    let mut editor = editor_with("one\n");
    editor.set_evil(true);
    build(&mut view, &editor, 900, 600);
    let frame = view.window_frames()[0];
    keys(&mut editor, "s-L");
    for at in ["above", "center", "top"] {
        set(&mut editor, "preview-placement", at);
        for (key, strip) in [("s-h", true), ("s-j", false)] {
            keys(&mut editor, key);
            build(&mut view, &editor, 900, 600);
            assert_eq!(view.strip_texts().is_empty(), !strip, "{at} {key}");
            assert_eq!(view.row_texts().is_empty(), strip, "{at} {key}");
            let now = view.window_frames()[0];
            assert_eq!(
                (now.rect, now.mode_line),
                (frame.rect, frame.mode_line),
                "{at}"
            );
            let float = view.chrome.float().expect("a box");
            let float = view.chrome_rect(float).unwrap();
            let mode = frame.mode_line.unwrap();
            assert!(
                float.height > 0 && float.y + float.height <= mode.y,
                "{at}: {float:?}"
            );
        }
    }
    // In the same place over a page of the system's web view, which gets a hole there.
    set(&mut editor, "preview-placement", "center");
    editor.create_buffer("other");
    editor.set_web_host(true);
    editor.browse("https://example.test/").unwrap();
    let mut places = Vec::new();
    for key in ["s-j", "s-k"] {
        keys(&mut editor, key);
        build(&mut view, &editor, 900, 600);
        let float = view.chrome.float().expect("a box");
        let float = view.chrome_rect(float).unwrap();
        assert_eq!(view.over_windows(), [Some(float), None]);
        places.push((editor.is_web_page(editor.current_buffer()), float));
    }
    assert_ne!(places[0].0, places[1].0, "one of the two is the page");
    assert_eq!(places[0].1, places[1].1);
    // Always at the top: the windows start below it, and a step shows nothing more.
    set(&mut editor, "workspace-preview", "strip");
    keys(&mut editor, "s-l");
    build(&mut view, &editor, 900, 600);
    assert_eq!(view.chrome.top_strip_len(), 2);
    assert!(view.strip_texts().is_empty());
    assert!(view.window_frames()[0].rect.y > frame.rect.y);
}

// spec: engine/faces-themes#R89
#[test]
fn the_which_key_panel_is_shown_over_the_windows() {
    let mut view = View::new(1.0);
    let mut editor = editor_with("one\n");
    build(&mut view, &editor, 900, 600);
    let frame = view.window_frames()[0];
    editor.handle_key("C-x".parse().unwrap());
    view.set_which_key(editor.which_key());
    set(&mut editor, "which-key-placement", "above");
    build(&mut view, &editor, 900, 600);
    let panel = view.which_key_rect().expect("the panel");
    let mode = frame.mode_line.unwrap();
    assert_eq!(view.window_frames()[0].rect, frame.rect);
    assert!(panel.y.abs_diff(0) > 0 && (panel.y + panel.height).abs_diff(mode.y) <= 1);
    assert_eq!(panel.width, 900);
}
