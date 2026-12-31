//! What of a mode line fits in its window (decision 0022): the parts are measured in cells
//! as `ui.css` lays them out, and shortened or dropped by priority until the line fits, so
//! that the right end (the mode) is never pushed out of a narrow split. The breadcrumbs go
//! first; the directory is shortened as doom-modeline's `truncate-upto-project` does
//! (`engine/src/view` to `e/s/view`, 5) and then goes (10); a segment is shortened before
//! it goes (a branch `feature/mode-line` to `f/mode-line`, then to
//! [`SEGMENT_SHORT_CHARS`] with `…`, as `doom-modeline-vcs-max-length`); then caffeinate's `awake` (40), a job's text (50), the workspace
//! (70), the matches (80), the remote host (90), the running command (100),
//! the scroll position (120) and the lock (130); each segment goes at its own priority
//! (version control's 20, the project's 30, most of the right end 40, the diagnostics 110,
//! decision 0150). The buffer's name is cut last.
//!
//! The estimate counts characters, which is what the mode line's monospaced font draws;
//! `ui.css` still lets the position shrink, as a margin for what the count gets wrong (a
//! wide character, a page's bar).

use super::{fit_crumbs, ModeLineText};

/// The width of `text` in cells.
fn chars(text: &str) -> f32 {
    text.chars().count() as f32
}

/// What the parts of `text` take, in cells, without the breadcrumbs: margins, padding and
/// text as `ui.css` gives them.
fn width_without_crumbs(text: &ModeLineText) -> f32 {
    let mut cells = 0.0;
    if text.state.is_some() {
        // An edge of colour half a cell wide.
        cells += 0.5;
    }
    if !text.workspace.is_empty() {
        cells += chars(&text.workspace) + 3.0;
    }
    if let Some(bar) = &text.bar {
        // The path and the title give way in the stylesheet; the padlock and the host do
        // not.
        cells += 4.0 + chars(&bar.subdomain) + chars(&bar.domain);
    }
    if text.icon.is_some() {
        cells += 3.6;
    } else if !text.name.is_empty() {
        cells += 2.0;
    }
    // At least four cells wide in the stylesheet.
    if !text.name.is_empty() {
        cells += chars(&text.name).max(4.0);
    }
    if text.modified {
        cells += 1.1;
    }
    if text.read_only {
        cells += 1.5;
    }
    if !text.dir.is_empty() {
        cells += chars(&text.dir) + 1.0;
    }
    if let Some(host) = &text.host {
        cells += chars(host) + 3.5;
    }
    for segment in text.segments.iter().filter(|s| s.left) {
        cells += segment_width(segment);
    }
    if let Some(running) = &text.running {
        // The name and a time such as `12s` or `3:07`.
        cells += chars(&running.name) + 7.0;
    }
    if text.waiting {
        cells += chars("waiting") + 3.5;
    }
    if let Some(matches) = &text.matches {
        cells += chars(matches) + 2.0;
    }
    if !text.position.is_empty() {
        cells += chars(&text.position) + 4.0;
    }
    cells + right_width(text)
}

/// The right end: its padding, each part and its gap, the mode's icon and the mode; at
/// least the twelve cells the stylesheet keeps for it.
fn right_width(text: &ModeLineText) -> f32 {
    // The gap before it, and the line's margin after the mode.
    let mut cells = 3.5;
    if let Some(job) = text.job.as_ref().filter(|job| !job.text.is_empty()) {
        cells += chars(&job.text) + 2.0;
    }
    for segment in text.segments.iter().filter(|s| !s.left) {
        cells += segment_width(segment);
    }
    if let Some(awake) = &text.awake {
        // `awake` and a time such as `1:23`.
        cells += if awake.until.is_some() { 12.0 } else { 7.0 };
    }
    if let Some(icon) = &text.icon {
        // Agda's logo is two cells wide (ui.css).
        cells += if icon.shape == "agda" { 2.5 } else { 1.5 };
    }
    (cells + chars(&text.mode)).max(12.0)
}

/// What a segment takes: its text, its gap and its icon.
fn segment_width(segment: &super::Segment) -> f32 {
    let icon = if segment.icon.is_some() { 1.4 } else { 0.0 };
    chars(&segment.text) + 2.0 + icon
}

/// What the breadcrumbs take: each crumb and the ` › ` after every one but the last.
fn crumbs_width(crumbs: &[String]) -> f32 {
    let text: f32 = crumbs.iter().map(|crumb| chars(crumb)).sum();
    text + 3.0 * crumbs.len().saturating_sub(1) as f32
}

/// A way of making a line narrower.
type Narrow = fn(&mut ModeLineText);

/// The ways of making a line narrower besides the segments, each at its priority: lower
/// goes first.
const STEPS: [(i32, Narrow); 10] = [
    (5, |text| text.dir = shorten_path(&text.dir)),
    (10, |text| text.dir.clear()),
    (40, |text| text.awake = None),
    // The job's line along the top stays; its text goes.
    (50, |text| {
        if let Some(job) = &mut text.job {
            job.text.clear();
        }
    }),
    // Every window of the workspace names it, and the row of workspaces does too.
    (70, |text| text.workspace.clear()),
    (80, |text| text.matches = None),
    (90, |text| text.host = None),
    (100, |text| text.running = None),
    // `12:4  Top` to `12:4`.
    (120, |text| {
        if let Some((at, _)) = text.position.split_once("  ") {
            text.position = at.to_owned();
        }
    }),
    (130, |text| text.read_only = false),
];

/// How many characters a segment keeps when it is shortened, `…` included.
pub(crate) const SEGMENT_SHORT_CHARS: usize = 12;

/// `path` with each directory before the last cut to its first character (two for a hidden
/// one, `.config` to `.c`): `engine/src/view` to `e/s/view`, `~/edom/core` to `~/e/core`.
pub(crate) fn shorten_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    let last = parts.len().saturating_sub(1);
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            if index == last || part.is_empty() || *part == "~" {
                return (*part).to_owned();
            }
            let keep = if part.starts_with('.') { 2 } else { 1 };
            part.chars().take(keep).collect()
        })
        .collect::<Vec<String>>()
        .join("/")
}

/// A segment's text shortened: as a path ([`shorten_path`]), then cut to
/// [`SEGMENT_SHORT_CHARS`] with `…` at the end.
pub(crate) fn shorten_segment(text: &str) -> String {
    let short = shorten_path(text);
    if short.chars().count() <= SEGMENT_SHORT_CHARS {
        return short;
    }
    let mut cut: String = short.chars().take(SEGMENT_SHORT_CHARS - 1).collect();
    cut.push('\u{2026}');
    cut
}

/// One way of making a line narrower: a step of [`STEPS`], or the segments of a priority
/// shortened, or dropped.
#[derive(Clone, Copy)]
enum Step {
    Part(Narrow),
    Shorten(i32),
    Segments(i32),
}

/// The steps for `text`, in the order they are tried: by priority, the segments of a
/// priority after the part of the same, shortened before they go.
fn steps(text: &ModeLineText) -> Vec<Step> {
    let mut steps: Vec<(i32, u8, Step)> = STEPS
        .iter()
        .map(|(priority, step)| (*priority, 0, Step::Part(*step)))
        .collect();
    let mut priorities: Vec<i32> = text.segments.iter().map(|s| s.priority).collect();
    priorities.sort_unstable();
    priorities.dedup();
    for p in priorities {
        steps.push((p, 1, Step::Shorten(p)));
        steps.push((p, 2, Step::Segments(p)));
    }
    steps.sort_by_key(|(priority, kind, _)| (*priority, *kind));
    steps.into_iter().map(|(_, _, step)| step).collect()
}

/// Make `text` fit in a window `columns` cells wide, with `crumbs` (all of them, outermost
/// first) in what room is left. A window whose width is not known yet (`0`) gets the
/// crumbs that fit in 40 cells and everything else.
pub(crate) fn fit_mode_line(text: &mut ModeLineText, columns: usize, crumbs: Vec<String>) {
    // The line is as wide as the window's text area and its padding, part of which the
    // state's block takes back: half a cell more than the text's whole columns, at least.
    let room = columns as f32 + 0.5;
    let rest = width_without_crumbs(text);
    // The crumbs take what is left, and never more than a third of a wide window.
    let budget = match columns {
        0 => 40,
        _ => ((room - rest).max(0.0) as usize).min((columns / 3).max(40)),
    };
    let total = crumbs.len();
    let kept = fit_crumbs(crumbs, budget);
    // The innermost alone may be wider than the room: then there are none.
    if crumbs_width(&kept) <= budget as f32 {
        let shown = kept.iter().filter(|crumb| *crumb != "\u{2026}").count();
        text.crumbs_dropped = total - shown;
        text.crumbs = kept;
    }
    if columns == 0 {
        return;
    }
    let width = |text: &ModeLineText| width_without_crumbs(text) + crumbs_width(&text.crumbs);
    for step in steps(text) {
        if width(text) <= room {
            return;
        }
        match step {
            Step::Part(step) => step(text),
            Step::Shorten(priority) => {
                for segment in text.segments.iter_mut().filter(|s| s.priority == priority) {
                    segment.text = shorten_segment(&segment.text);
                }
            }
            Step::Segments(priority) => text.segments.retain(|s| s.priority != priority),
        }
    }
    // Then the name: cut, with `…` at the end.
    let over = (width(text) - room).ceil();
    if over > 0.0 && !text.name.is_empty() {
        let keep = (chars(&text.name) - over - 1.0).max(1.0) as usize;
        if keep < text.name.chars().count() {
            let mut name: String = text.name.chars().take(keep).collect();
            name.push('\u{2026}');
            text.name = name;
        }
    }
    // A window a few cells wide keeps the state and the mode, and what else fits.
    for step in LAST_STEPS {
        if width(text) <= room {
            return;
        }
        step(text);
    }
}

/// After the name was cut: what goes in a very narrow window, in order.
const LAST_STEPS: [fn(&mut ModeLineText); 4] = [
    |text| text.position.clear(),
    |text| text.icon = None,
    |text| text.name.clear(),
    |text| text.waiting = false,
];
