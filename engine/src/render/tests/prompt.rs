//! Offscreen renders of a prompt: the candidate rows, the prompt line and the two cursors.
//! Skipped visibly when there is no GPU, like the other render tests.

use super::*;
use crate::view::tests::prompt::numbered_prompt;
use crate::view::tests::prompt::MAX_CANDIDATE_ROWS;

#[test]
fn a_prompt_draws_candidate_rows_and_highlights_the_selected_one() {
    with_renderer(
        "a_prompt_draws_candidate_rows_and_highlights_the_selected_one",
        |renderer| {
            let theme = Theme::default();
            let mut editor = editor_with("main text\nsecond line");
            editor.set_candidate_rows(edom_core::RowLimit::Rows(MAX_CANDIDATE_ROWS));
            let before = draw(renderer, &editor, 480, 400);
            assert!(renderer.prompt_rects().is_none());

            editor.prompt(numbered_prompt(30)).unwrap();
            let frame = draw(renderer, &editor, 480, 400);
            let rects = renderer.prompt_rects().expect("a prompt was drawn").clone();
            assert_eq!(rects.rows.len(), MAX_CANDIDATE_ROWS);
            assert_eq!(rects.selected, Some(0));

            // The selected row is a band in the selection colour with text on it.
            let selected = rects.rows[0];
            let band = count_in(&frame, selected, theme.selection);
            assert!(band > area(selected) / 2, "{band} of {}", area(selected));
            assert!(count_in(&frame, selected, theme.foreground) > 0);
            assert_eq!(count_in(&frame, selected, theme.echo_background), 0);
            // The other rows are text on the echo area's background, with no highlight.
            for row in &rects.rows[1..] {
                assert_eq!(count_in(&frame, *row, theme.selection), 0, "{row:?}");
                let ink = count_other(&frame, *row, theme.echo_background);
                assert!(
                    ink > 50 && ink < area(*row) / 2,
                    "{ink} inked pixels in {row:?}"
                );
                assert!(count_in(&frame, *row, theme.foreground) > 0);
            }

            // The annotation is dimmer than the candidate: where it is drawn, nothing has the
            // full foreground colour.
            let (cell_w, _) = renderer.cell_size();
            let row = rects.rows[1];
            let text_width = ("candidate-10".len() as u32 + 1) * cell_w;
            let annotation = Rect {
                x: row.x + text_width + cell_w,
                width: row.width - text_width - cell_w,
                ..row
            };
            assert!(count_other(&frame, annotation, theme.echo_background) > 20);
            assert_eq!(count_in(&frame, annotation, theme.foreground), 0);

            // The prompt line: text, and the cursor block after it.
            let echo = renderer.echo_rect().unwrap();
            assert!(count_other(&frame, echo, theme.echo_background) > 50);
            let cursor = renderer.cursor_rect().expect("the prompt's cursor");
            assert!(cursor.y >= echo.y);
            assert_eq!(count_other(&frame, cursor, theme.cursor), 0);

            // The buffer above keeps its text and its cursor becomes an outline.
            let hollow = rects.inactive_cursor.expect("the buffer's cursor");
            assert_eq!(
                count_other(&before, hollow, theme.cursor),
                0,
                "solid before"
            );
            let edge = count_in(&frame, hollow, theme.cursor);
            assert!(
                edge > 0 && edge < area(hollow) / 2,
                "{edge} of {}",
                area(hollow)
            );
            assert!(count_in(&frame, hollow, theme.background) > area(hollow) / 2);
            let first_line = Rect {
                x: 0,
                y: 0,
                width: 480,
                height: hollow.y,
            };
            let row_of = |frame: &Frame, rect: Rect| {
                let (start, end) = (rect.y * frame.width, (rect.y + rect.height) * frame.width);
                frame.pixels[start as usize..end as usize].to_vec()
            };
            assert_eq!(row_of(&before, first_line), row_of(&frame, first_line));
        },
    );
}

#[test]
fn the_highlight_follows_the_selection_and_the_rows_follow_the_input() {
    with_renderer(
        "the_highlight_follows_the_selection_and_the_rows_follow_the_input",
        |renderer| {
            let theme = Theme::default();
            let mut editor = Editor::new();
            editor.prompt(numbered_prompt(30)).unwrap();
            keys(&mut editor, "C-n C-n");
            let frame = draw(renderer, &editor, 480, 400);
            let rects = renderer.prompt_rects().unwrap().clone();
            assert_eq!(rects.selected, Some(2));
            for (i, row) in rects.rows.iter().enumerate() {
                let band = count_in(&frame, *row, theme.selection);
                if i == 2 {
                    assert!(band > area(*row) / 2, "row {i}: {band}");
                } else {
                    assert_eq!(band, 0, "row {i}");
                }
            }

            // Typing leaves one match: the list shrinks to one row, just above the prompt
            // line, highlighted; the text area takes the rest.
            let all = rects.rows;
            type_text(&mut editor, "-17");
            let frame = draw(renderer, &editor, 480, 400);
            let rects = renderer.prompt_rects().unwrap().clone();
            assert_eq!(rects.rows.len(), 1);
            let one = rects.rows[0];
            assert_eq!(one.y, all[all.len() - 1].y);
            assert!(count_in(&frame, one, theme.selection) > area(one) / 2);
            for row in &all[..all.len() - 1] {
                assert_eq!(count_in(&frame, *row, theme.echo_background), 0, "{row:?}");
            }

            // No match: no rows and nothing highlighted.
            type_text(&mut editor, "x");
            let frame = draw(renderer, &editor, 480, 400);
            assert!(renderer.prompt_rects().unwrap().rows.is_empty());
            for row in &all {
                assert_eq!(count_in(&frame, *row, theme.selection), 0, "{row:?}");
            }

            // Aborting returns the frame to what it is without a prompt.
            editor.abort_prompt();
            let after = draw(renderer, &editor, 480, 400);
            assert_eq!(after, draw(renderer, &Editor::new(), 480, 400));
        },
    );
}

// spec: engine/rendering#R36
#[test]
fn the_prompt_cursor_is_a_bar_in_insert_state_and_a_block_in_normal_state() {
    with_renderer(
        "the_prompt_cursor_is_a_bar_in_insert_state_and_a_block_in_normal_state",
        |renderer| {
            let theme = Theme::default();
            let mut editor = evil_editor_with("abc");
            keys(&mut editor, "SPC :");
            type_text(&mut editor, "undo");
            let frame = draw(renderer, &editor, 480, 300);
            let echo = renderer.echo_rect().unwrap();
            let bar = renderer.cursor_rect().expect("cursor visible");
            assert_eq!(bar.width, 2);
            assert!(bar.y >= echo.y);
            assert_eq!(count_other(&frame, bar, theme.cursor), 0);
            // Only the bar, the buffer's hollow cursor and the block of normal state in the
            // mode line have the cursor colour: the row of workspaces is not shown.
            let hollow = renderer.prompt_rects().unwrap().inactive_cursor.unwrap();
            assert!(renderer.workspace_marks().is_empty());
            let mode_line = renderer.mode_line().unwrap().rect;
            let everything = Rect {
                x: 0,
                y: 0,
                width: 480,
                height: 300,
            };
            assert_eq!(
                count_in(&frame, everything, theme.cursor),
                area(bar)
                    + count_in(&frame, hollow, theme.cursor)
                    + count_in(&frame, mode_line, theme.cursor)
            );

            keys(&mut editor, "ESC");
            let frame = draw(renderer, &editor, 480, 300);
            let block = renderer.cursor_rect().expect("cursor visible");
            let (cell_w, _) = renderer.cell_size();
            assert!(block.width.abs_diff(cell_w) <= 1, "{block:?}");
            assert!(block.x < bar.x, "on the last character, not after it");
            assert!(count_in(&frame, block, theme.cursor) > area(block) / 2);
            // The character under it, in the cursor's text colour: a thin face's strokes
            // (JuliaMono at 14 px) are not wholly that colour anywhere, so only that
            // something other than the block is drawn there.
            assert!(count_other(&frame, block, theme.cursor) > 0);

            // Scale 2 and a small frame render too.
            renderer.set_scale_factor(2.0);
            let frame = draw(renderer, &editor, 300, 120);
            assert_eq!(frame.pixels.len(), 300 * 120);
            assert!(renderer.cursor_rect().is_some());
        },
    );
}
