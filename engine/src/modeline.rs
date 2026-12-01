//! One window's mode line as elements of the window's document: what
//! [`crate::view::ModeLineText`] says, laid out by `ui.css` in the order of the owner's
//! doom-modeline (decision 0021).
//!
//! ```text
//! modeline(.inactive)
//!   progress(.shimmer)            absolute, along the top edge: a page loading, a long job
//!   state.normal|insert|visual    the evil state's block, at the left edge
//!   span.workspace  span.place    the workspace's name as a pill; `2/5`
//!   bar                           a page's bar (crate::bar)
//!   icon.SHAPE.TINT > i *         the buffer's icon, drawn as boxes
//!   span.name  dot  lock > shackle, case  span.dir
//!   span.host                     a terminal's remote host, as a pill
//!   segments > segment *          the left segments: version control's branch
//!     segment > icon, span
//!   span.running  span.waiting  span.matches  span.position
//!   crumbs > span.outer *, span.inner   one per crumb
//!   right                         at the right end
//!     span.job  misc > segment *  span.awake  icon  span.mode
//! ```
//!
//! The segments are the core's and the packages' (decision 0150): what each shows, in the
//! colour of its face, and the command a click on it runs come from the editor, and nothing
//! here knows one from another. Every part is a [`ModeLinePart`]: a click on it runs a
//! command (decision 0022, `engine/src/engine/clicks.rs`), and the part under the pointer
//! has the attribute `hover` (`crate::chrome`).
//!
//! The elements are made once per window and kept; each frame sets the texts and classes,
//! and a tree edit restyles only what it touched, so a frame that changes nothing in the
//! mode line restyles nothing. Three things move with the clock rather than the editor: the
//! time a terminal's command has run, written once a second while it runs, the shimmer
//! of a job that cannot say how far it has come, and the time caffeinate has left, written
//! once a minute. [`ModeLineElements::sync`] says when the
//! next of those is due.

use std::time::{Duration, Instant};

use edom_core::{NodeId, Tree};

use crate::bar::BarElements;
use crate::chrome::{element, span, Span};
use crate::view::{set_chrome_text, Icon, ModeLineText, Segment};

/// Children of an icon: each shape positions the ones it uses (`ui.css`).
const ICON_PARTS: [&str; 6] = ["a", "b", "c", "d", "e", "f"];

/// One loop of the shimmer of a job that cannot say how far it has come.
const SHIMMER_PERIOD: Duration = Duration::from_millis(1600);

/// How often the shimmer moves: often enough to look like motion, rarely enough to cost
/// nothing worth measuring (a style attribute of one element).
const SHIMMER_STEP: Duration = Duration::from_millis(50);

/// How much of the line the shimmer covers, in thousandths.
const SHIMMER_WIDTH: i64 = 300;

/// A part of a mode line, for what a click on it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModeLinePart {
    /// The evil state's block.
    State,
    /// The workspace's pill.
    Workspace,
    /// The buffer's place in the workspace (`2/5`).
    Place,
    /// A page's bar: its padlock, host, path and title.
    Bar,
    /// The buffer's icon, name, modified dot and lock.
    Name,
    Dir,
    /// A terminal's remote host.
    Host,
    /// A terminal's running command.
    Running,
    /// A terminal waiting for the owner.
    Waiting,
    Matches,
    Position,
    /// One of the breadcrumbs: its index among all of them, the outermost 0. The `…` that
    /// stands for the outer ones names the innermost of those.
    Crumb(usize),
    Job,
    /// A piece of a segment (decision 0150): the segment's name and which piece.
    Segment(&'static str, u16),
    /// caffeinate keeping the Mac awake (decision 0038).
    Awake,
    /// The mode and its icon.
    Mode,
}

/// An icon: the element whose classes pick the shape, with its parts.
#[derive(Debug, Clone, Copy)]
struct IconElement {
    element: NodeId,
}

impl IconElement {
    fn build(tree: &mut Tree, parent: NodeId) -> IconElement {
        let element = element(tree, parent, "icon", &[("class", "hidden")]);
        for part in ICON_PARTS {
            element_with_class(tree, element, "i", part);
        }
        IconElement { element }
    }

    fn sync(&self, tree: &mut Tree, icon: Option<Icon>) {
        let class = match icon {
            Some(icon) => format!("{} {}", icon.shape, icon.tint),
            None => "hidden".to_owned(),
        };
        set_class(tree, self.element, &class);
    }
}

/// The elements of one piece of a segment: an icon and the text.
#[derive(Debug, Clone, Copy)]
struct SegmentElement {
    element: NodeId,
    icon: IconElement,
    label: Span,
    part: (&'static str, u16),
}

impl SegmentElement {
    fn build(tree: &mut Tree, parent: NodeId) -> SegmentElement {
        let element = element(tree, parent, "segment", &[]);
        let icon = IconElement::build(tree, element);
        let label = span(tree, element, "span", "");
        SegmentElement {
            element,
            icon,
            label,
            part: ("", 0),
        }
    }

    fn sync(&mut self, tree: &mut Tree, segment: &Segment) {
        self.icon.sync(
            tree,
            segment.icon.map(|shape| Icon {
                shape,
                tint: "plain",
            }),
        );
        set_chrome_text(tree, self.label.text, &segment.text);
        let style = segment_style(segment);
        tree.set_attr(self.label.element, "style", style.as_deref())
            .expect("an element of this tree");
        self.part = (segment.name, segment.index);
    }
}

/// The `style` of a segment's text: every attribute of its face (decision 0149), or none
/// when its face sets none.
fn segment_style(segment: &Segment) -> Option<String> {
    let mut style = Vec::new();
    if let Some(c) = segment.color {
        style.push(format!("color: #{c:06x}"));
    }
    if let Some(c) = segment.background {
        style.push(format!("background-color: #{c:06x}"));
    }
    if segment.italic {
        style.push("font-style: italic".to_owned());
    }
    if segment.bold {
        style.push("font-weight: bold".to_owned());
    }
    (!style.is_empty()).then(|| style.join("; "))
}

/// Show `segments` under `parent`, one element each, hiding `parent` when there are none.
fn sync_segments<'a>(
    tree: &mut Tree,
    parent: NodeId,
    elements: &mut Vec<SegmentElement>,
    segments: impl Iterator<Item = &'a Segment>,
) {
    let segments: Vec<&Segment> = segments.collect();
    while elements.len() > segments.len() {
        let gone = elements.pop().expect("not empty");
        tree.remove(gone.element).expect("a segment of this tree");
    }
    while elements.len() < segments.len() {
        elements.push(SegmentElement::build(tree, parent));
    }
    set_class(
        tree,
        parent,
        if segments.is_empty() { "hidden" } else { "" },
    );
    for (element, segment) in elements.iter_mut().zip(segments) {
        element.sync(tree, segment);
    }
}

fn element_with_class(tree: &mut Tree, parent: NodeId, name: &str, class: &str) -> NodeId {
    element(tree, parent, name, &[("class", class)])
}

fn set_class(tree: &mut Tree, node: NodeId, class: &str) {
    tree.set_attr(node, "class", (!class.is_empty()).then_some(class))
        .expect("an element of this tree");
}

/// `class` with ` hidden` after it unless `shown`.
fn shown_class(tree: &mut Tree, node: NodeId, class: &str, shown: bool) {
    match (shown, class.is_empty()) {
        (true, _) => set_class(tree, node, class),
        (false, true) => set_class(tree, node, "hidden"),
        (false, false) => set_class(tree, node, &format!("{class} hidden")),
    }
}

/// How long something has run, as the mode line says it: `12s`, `3:07`, `1:02:03`.
pub(crate) fn elapsed_text(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}:{s:02}"),
        _ => format!("{h}:{m:02}:{s:02}"),
    }
}

/// caffeinate's part at `now`: `awake` and the time left (`awake 1:23`), or `awake` alone
/// until stopped; and when the time left next changes, once a minute.
pub(crate) fn awake_text(
    awake: &edom_core::Caffeinated,
    now: Instant,
) -> (String, Option<Instant>) {
    match awake.until {
        None => ("awake".to_owned(), None),
        Some(until) => {
            let left = until.saturating_duration_since(now);
            let text = format!("awake {}", edom_core::awake_left_text(left));
            (text, edom_core::awake_next_change(until, now))
        }
    }
}

/// Where the shimmer starts at `phase` of its loop, in thousandths of the line: it comes
/// in at the left and goes out at the right.
pub(crate) fn shimmer_left(phase: Duration) -> i64 {
    let loop_ms = SHIMMER_PERIOD.as_millis() as i64;
    let at = (phase.as_millis() as i64) % loop_ms;
    -SHIMMER_WIDTH + at * (1000 + SHIMMER_WIDTH) / loop_ms
}

/// What the line along the top edge shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Hidden,
    /// This many thousandths of the mode line.
    Fraction(u16),
    /// The shimmer, starting this many thousandths along.
    Shimmer(i64),
}

/// The elements of one window's mode line.
#[derive(Debug, Clone)]
pub(crate) struct ModeLineElements {
    progress: NodeId,
    state: Span,
    workspace: Span,
    place: Span,
    bar: BarElements,
    icon: IconElement,
    name: Span,
    dot: NodeId,
    lock: NodeId,
    dir: Span,
    host: Span,
    /// The left segments' container, and one element per piece shown.
    left: NodeId,
    left_segments: Vec<SegmentElement>,
    running: Span,
    waiting: Span,
    matches: Span,
    position: Span,
    crumbs: NodeId,
    /// One per crumb shown, outermost first, with the crumb each names.
    crumb_spans: Vec<(Span, usize)>,
    job: Span,
    /// The right segments' container, and one element per piece shown.
    misc: NodeId,
    right_segments: Vec<SegmentElement>,
    awake: Span,
    mode_icon: IconElement,
    mode: Span,
    /// What the line along the top was last set to, so that an unchanged one is not set
    /// again.
    line: Line,
    /// When the shimmer started, for its phase.
    epoch: Option<Instant>,
}

impl ModeLineElements {
    /// The elements, as children of `modeline`.
    pub fn build(tree: &mut Tree, modeline: NodeId) -> ModeLineElements {
        let progress = element(tree, modeline, "progress", &[("class", "hidden")]);
        let state = span(tree, modeline, "state", "hidden");
        let workspace = span(tree, modeline, "span", "workspace");
        let place = span(tree, modeline, "span", "place");
        let bar = BarElements::build(tree, modeline);
        let icon = IconElement::build(tree, modeline);
        let name = span(tree, modeline, "span", "name");
        let dot = element(tree, modeline, "dot", &[("class", "hidden")]);
        let lock = element(tree, modeline, "lock", &[("class", "hidden")]);
        element(tree, lock, "shackle", &[]);
        element(tree, lock, "case", &[]);
        let dir = span(tree, modeline, "span", "dir");
        let host = span(tree, modeline, "span", "host hidden");
        let left = element(tree, modeline, "segments", &[("class", "hidden")]);
        let running = span(tree, modeline, "span", "running hidden");
        let waiting = span(tree, modeline, "span", "waiting hidden");
        let matches = span(tree, modeline, "span", "matches hidden");
        let position = span(tree, modeline, "span", "position");
        let crumbs = element(tree, modeline, "crumbs", &[("class", "hidden")]);
        let right = element(tree, modeline, "right", &[]);
        let job = span(tree, right, "span", "job hidden");
        let misc = element(tree, right, "misc", &[("class", "hidden")]);
        let awake = span(tree, right, "span", "awake hidden");
        let mode_icon = IconElement::build(tree, right);
        let mode = span(tree, right, "span", "mode");
        ModeLineElements {
            progress,
            state,
            workspace,
            place,
            bar,
            icon,
            name,
            dot,
            lock,
            dir,
            host,
            left,
            left_segments: Vec::new(),
            running,
            waiting,
            matches,
            position,
            crumbs,
            crumb_spans: Vec::new(),
            job,
            misc,
            right_segments: Vec::new(),
            awake,
            mode_icon,
            mode,
            line: Line::Hidden,
            epoch: None,
        }
    }

    /// Show `text` at `now`. Returns when the clock next changes what is shown (the time a
    /// command has run, the shimmer), if it will.
    pub fn sync(&mut self, tree: &mut Tree, text: &ModeLineText, now: Instant) -> Option<Instant> {
        let mut due: Option<Instant> = None;
        let mut at = |when: Instant| due = Some(due.map_or(when, |d| d.min(when)));

        match text.state {
            Some(state) => {
                set_chrome_text(tree, self.state.text, state.label());
                set_class(tree, self.state.element, state.class());
            }
            None => set_class(tree, self.state.element, "hidden"),
        }
        set_chrome_text(tree, self.workspace.text, &text.workspace);
        shown_class(
            tree,
            self.workspace.element,
            "workspace",
            !text.workspace.is_empty(),
        );
        let place = text
            .place
            .map(|(at, of)| format!("{at}/{of}"))
            .unwrap_or_default();
        set_chrome_text(tree, self.place.text, &place);
        shown_class(tree, self.place.element, "place", !place.is_empty());

        self.bar.sync(tree, text.bar.as_ref());
        self.icon.sync(tree, text.icon);
        set_chrome_text(tree, self.name.text, &text.name);
        let name = if text.icon.is_some() {
            "name"
        } else {
            "name lone"
        };
        shown_class(tree, self.name.element, name, !text.name.is_empty());
        shown_class(tree, self.dot, "", text.modified);
        shown_class(tree, self.lock, "", text.read_only);
        set_chrome_text(tree, self.dir.text, &text.dir);
        shown_class(tree, self.dir.element, "dir", !text.dir.is_empty());
        let host = text
            .host
            .as_deref()
            .map(|host| format!("@{host}"))
            .unwrap_or_default();
        set_chrome_text(tree, self.host.text, &host);
        shown_class(tree, self.host.element, "host", text.host.is_some());
        let left = text.segments.iter().filter(|s| s.left);
        sync_segments(tree, self.left, &mut self.left_segments, left);

        let running = match &text.running {
            Some(running) => {
                let elapsed = now.saturating_duration_since(running.since);
                // The next whole second.
                let next = Duration::from_secs(elapsed.as_secs() + 1);
                at(running.since + next);
                let time = elapsed_text(elapsed);
                match running.name.is_empty() {
                    true => format!("running {time}"),
                    false => format!("{} {time}", running.name),
                }
            }
            None => String::new(),
        };
        set_chrome_text(tree, self.running.text, &running);
        shown_class(tree, self.running.element, "running", !running.is_empty());
        // A hidden part keeps no text.
        set_chrome_text(
            tree,
            self.waiting.text,
            if text.waiting { "waiting" } else { "" },
        );
        shown_class(tree, self.waiting.element, "waiting", text.waiting);
        let matches = text.matches.as_deref().unwrap_or("");
        set_chrome_text(tree, self.matches.text, matches);
        shown_class(tree, self.matches.element, "matches", !matches.is_empty());
        set_chrome_text(tree, self.position.text, &text.position);
        shown_class(
            tree,
            self.position.element,
            "position",
            !text.position.is_empty(),
        );

        self.sync_crumbs(tree, text);

        let job = text.job.as_ref().map(|job| job.text.as_str()).unwrap_or("");
        set_chrome_text(tree, self.job.text, job);
        shown_class(tree, self.job.element, "job", !job.is_empty());
        let right = text.segments.iter().filter(|s| !s.left);
        sync_segments(tree, self.misc, &mut self.right_segments, right);
        let awake = match &text.awake {
            Some(awake) => {
                let (label, next) = awake_text(awake, now);
                if let Some(next) = next {
                    at(next);
                }
                label
            }
            None => String::new(),
        };
        set_chrome_text(tree, self.awake.text, &awake);
        shown_class(tree, self.awake.element, "awake", !awake.is_empty());
        self.mode_icon.sync(tree, text.icon);
        set_chrome_text(tree, self.mode.text, &text.mode);

        // The line along the top: how far a page has loaded or a job has come, or the
        // shimmer of one that cannot say.
        let page = text.bar.as_ref().and_then(|bar| bar.progress);
        let line = match (page, &text.job) {
            (Some(per_mille), _) => Line::Fraction(per_mille),
            (None, Some(job)) => match job.fraction {
                Some(per_mille) => Line::Fraction(per_mille.clamp(30, 1000)),
                None => {
                    let epoch = *self.epoch.get_or_insert(now);
                    at(now + SHIMMER_STEP);
                    Line::Shimmer(shimmer_left(now.saturating_duration_since(epoch)))
                }
            },
            (None, None) => Line::Hidden,
        };
        if !matches!(line, Line::Shimmer(_)) {
            self.epoch = None;
        }
        if line != self.line {
            self.line = line;
            let tenths = |n: i64| {
                format!(
                    "{}{}.{}%",
                    if n < 0 { "-" } else { "" },
                    n.abs() / 10,
                    n.abs() % 10
                )
            };
            match line {
                Line::Hidden => set_class(tree, self.progress, "hidden"),
                Line::Fraction(per_mille) => {
                    let style = format!("width: {}", tenths(i64::from(per_mille)));
                    tree.set_attr(self.progress, "style", Some(&style))
                        .expect("an element of this tree");
                    set_class(tree, self.progress, "");
                }
                Line::Shimmer(left) => {
                    let style = format!("left: {}; width: {}", tenths(left), tenths(SHIMMER_WIDTH));
                    tree.set_attr(self.progress, "style", Some(&style))
                        .expect("an element of this tree");
                    set_class(tree, self.progress, "shimmer");
                }
            }
        }
        due
    }

    /// The crumbs: one span each, the outer ones dimmed and followed by ` › `, the
    /// innermost in bold.
    fn sync_crumbs(&mut self, tree: &mut Tree, text: &ModeLineText) {
        let count = text.crumbs.len();
        resize_spans(tree, self.crumbs, &mut self.crumb_spans, count, 0);
        set_class(tree, self.crumbs, if count == 0 { "hidden" } else { "" });
        // With `…` first, the crumb after it is the first one not dropped.
        let elided = text.crumbs_dropped > 0;
        for (index, crumb) in text.crumbs.iter().enumerate() {
            let last = index + 1 == count;
            let label = match last {
                true => crumb.clone(),
                false => format!("{crumb} \u{203A} "),
            };
            let (span, names) = &mut self.crumb_spans[index];
            set_chrome_text(tree, span.text, &label);
            set_class(tree, span.element, if last { "inner" } else { "outer" });
            *names = match elided {
                true => (text.crumbs_dropped + index).saturating_sub(1),
                false => index,
            };
        }
    }

    /// Every element that is a part, with the part it is.
    fn parts(&self) -> impl Iterator<Item = (NodeId, ModeLinePart)> + '_ {
        let fixed = [
            (self.state.element, ModeLinePart::State),
            (self.workspace.element, ModeLinePart::Workspace),
            (self.place.element, ModeLinePart::Place),
            (self.bar.element(), ModeLinePart::Bar),
            (self.icon.element, ModeLinePart::Name),
            (self.name.element, ModeLinePart::Name),
            (self.dot, ModeLinePart::Name),
            (self.lock, ModeLinePart::Name),
            (self.dir.element, ModeLinePart::Dir),
            (self.host.element, ModeLinePart::Host),
            (self.running.element, ModeLinePart::Running),
            (self.waiting.element, ModeLinePart::Waiting),
            (self.matches.element, ModeLinePart::Matches),
            (self.position.element, ModeLinePart::Position),
            (self.job.element, ModeLinePart::Job),
            (self.awake.element, ModeLinePart::Awake),
            (self.mode_icon.element, ModeLinePart::Mode),
            (self.mode.element, ModeLinePart::Mode),
        ];
        let crumbs = self
            .crumb_spans
            .iter()
            .map(|(span, index)| (span.element, ModeLinePart::Crumb(*index)));
        let segments = self
            .left_segments
            .iter()
            .chain(&self.right_segments)
            .map(|s| (s.element, ModeLinePart::Segment(s.part.0, s.part.1)));
        fixed.into_iter().chain(crumbs).chain(segments)
    }

    /// The part `node` (an element of the mode line, or something in one) belongs to, and
    /// the part's element.
    pub fn part_of(&self, tree: &Tree, node: NodeId) -> Option<(ModeLinePart, NodeId)> {
        tree.ancestors(node).find_map(|ancestor| {
            let id = ancestor.id();
            self.parts()
                .find(|(element, _)| *element == id)
                .map(|(element, part)| (part, element))
        })
    }

    /// Every part's elements, for where they were drawn. A part may have more than one
    /// (the name has its icon, dot and lock); one not shown has no box.
    pub fn part_elements(&self) -> Vec<(ModeLinePart, NodeId)> {
        self.parts()
            .map(|(element, part)| (part, element))
            .collect()
    }
}

/// Make `spans` have `count` spans under `parent`, new ones naming `blank`.
fn resize_spans<T: Copy>(
    tree: &mut Tree,
    parent: NodeId,
    spans: &mut Vec<(Span, T)>,
    count: usize,
    blank: T,
) {
    while spans.len() > count {
        let (span, _) = spans.pop().expect("not empty");
        tree.remove(span.element).expect("a span of this tree");
    }
    while spans.len() < count {
        spans.push((span(tree, parent, "span", ""), blank));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_time_reads_as_seconds_then_minutes_then_hours() {
        assert_eq!(elapsed_text(Duration::from_millis(400)), "0s");
        assert_eq!(elapsed_text(Duration::from_secs(12)), "12s");
        assert_eq!(elapsed_text(Duration::from_secs(187)), "3:07");
        assert_eq!(elapsed_text(Duration::from_secs(3723)), "1:02:03");
    }

    // spec: engine/faces-themes#R56
    #[test]
    fn a_segment_is_drawn_in_every_attribute_of_its_face() {
        let mut segment = Segment {
            name: "test",
            index: 0,
            left: false,
            priority: 40,
            text: "x".to_owned(),
            color: None,
            background: None,
            italic: false,
            bold: false,
            icon: None,
        };
        assert_eq!(segment_style(&segment), None);
        segment.color = Some(0x112233);
        assert_eq!(segment_style(&segment).as_deref(), Some("color: #112233"));
        segment.background = Some(0xffeedd);
        segment.italic = true;
        segment.bold = true;
        assert_eq!(
            segment_style(&segment).as_deref(),
            Some(
                "color: #112233; background-color: #ffeedd; font-style: italic; \
                 font-weight: bold"
            )
        );
    }

    #[test]
    fn the_shimmer_comes_in_at_the_left_and_goes_out_at_the_right() {
        assert_eq!(shimmer_left(Duration::ZERO), -SHIMMER_WIDTH);
        let half = shimmer_left(SHIMMER_PERIOD / 2);
        assert!(half > 0 && half < 1000, "{half}");
        assert!(shimmer_left(SHIMMER_PERIOD - Duration::from_millis(1)) > 990);
        assert_eq!(shimmer_left(SHIMMER_PERIOD), -SHIMMER_WIDTH);
    }
}
