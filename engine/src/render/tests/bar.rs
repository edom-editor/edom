//! Offscreen renders of a web page's mode line (WV-0026): the progress line along its top
//! edge, the padlock and "not secure", on the light and the dark theme.

use super::*;
use crate::view::tests::bar::{secure, web_editor, web_state, PAGE};
use edom_core::{WebEvent, WebPhase};

/// The top `rows` pixel rows of `line`, from `x0` to `x1` in thousandths of its width.
fn top(line: Rect, rows: u32, from: u32, to: u32) -> Rect {
    Rect {
        x: line.x + line.width * from / 1000,
        y: line.y,
        width: line.width * (to - from) / 1000,
        height: rows,
    }
}

fn the_bar_draws(renderer: &mut Renderer, theme: Theme) {
    renderer.set_theme(theme.clone());
    let (mut editor, buffer) = web_editor(PAGE);
    let loading = draw(renderer, &editor, 640, 200);
    let line = renderer.mode_line().expect("mode line").rect;
    // 40% of the way: the line's first part is the cursor's colour, two pixels high, and
    // the rest is not.
    let done = top(line, 2, 0, 380);
    let drawn = count_in(&loading, done, theme.cursor);
    assert!(drawn > area(done) * 9 / 10, "{drawn} of {}", area(done));
    let rest = top(line, 2, 420, 1000);
    assert_eq!(count_in(&loading, rest, theme.cursor), 0);
    // Past the evil state's block at the left edge, which is the cursor's colour too.
    let below = Rect {
        y: line.y + 2,
        ..top(line, 2, 100, 380)
    };
    assert_eq!(
        count_in(&loading, below, theme.cursor),
        0,
        "only a thin line"
    );

    // More of it as the view says so; none when it has finished.
    editor.web_event(buffer, WebEvent::Progress(900));
    let later = draw(renderer, &editor, 640, 200);
    let more = top(line, 2, 0, 880);
    assert!(count_in(&later, more, theme.cursor) > area(more) * 9 / 10);
    web_state(&mut editor, buffer, WebPhase::Finished, PAGE, false);
    let unknown = draw(renderer, &editor, 640, 200);
    let past_state = top(line, line.height, 100, 1000);
    assert_eq!(count_in(&unknown, past_state, theme.cursor), 0);
    assert_eq!(count_in(&unknown, line, theme.warning()), 0);

    // A padlock: more ink than without it, none of it the warning colour.
    secure(&mut editor, buffer, true);
    let locked = draw(renderer, &editor, 640, 200);
    let ink = |frame: &Frame| count_in(frame, line, theme.echo_foreground);
    assert!(
        ink(&locked) > ink(&unknown) + 10,
        "{} {}",
        ink(&locked),
        ink(&unknown)
    );
    assert_eq!(count_in(&locked, line, theme.warning()), 0);

    // Insecure content: "mixed" in the warning colour, and no padlock.
    secure(&mut editor, buffer, false);
    let mixed = draw(renderer, &editor, 640, 200);
    assert!(count_in(&mixed, line, theme.warning()) > 10);

    // Over http: "not secure".
    let (mut editor, buffer) = web_editor("http://plain.example.org/");
    web_state(
        &mut editor,
        buffer,
        WebPhase::Finished,
        "http://plain.example.org/",
        false,
    );
    let plain = draw(renderer, &editor, 640, 200);
    let line = renderer.mode_line().expect("mode line").rect;
    assert!(count_in(&plain, line, theme.warning()) > 10);
}

#[test]
fn a_web_pages_mode_line_draws_progress_and_the_security_indicator() {
    with_renderer(
        "a_web_pages_mode_line_draws_progress_and_the_security_indicator",
        |renderer| the_bar_draws(renderer, Theme::light()),
    );
}

#[test]
fn the_browser_bar_draws_on_the_dark_theme() {
    with_renderer("the_browser_bar_draws_on_the_dark_theme", |renderer| {
        the_bar_draws(renderer, Theme::dark());
    });
}
