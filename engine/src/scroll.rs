//! The scroll position of a view, in pixels (docs/design/decisions/engine.md, EN-0006).
//!
//! A window that shows lines (a text buffer or a terminal) has a [`Scroll`]: `y`, the pixels
//! from the start of its content to the top of its box as shown. The first line shown is
//! `floor(y / line)` and the content is drawn `y mod line` pixels up. The core keeps whole
//! lines (`WindowView::top_line`, what commands read and write): that is the line at the
//! scroll's target. The trackpad moves `y` and the core's line follows it; a command that
//! moves the core's line has `y` glide there.

use std::time::{Duration, Instant};

/// One frame at 120 Hz: how often a glide asks to be drawn, and how far into its glide the
/// first frame after the key that started it is.
pub(crate) const FRAME: Duration = Duration::from_micros(8_333);

/// The longest glide.
const LONGEST: Duration = Duration::from_millis(150);

/// A glide from `from` to `to` pixels, started at `start`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Glide {
    from: f32,
    to: f32,
    start: Instant,
    duration: Duration,
}

impl Glide {
    /// Where the glide is at `now`: an ease-out (cubic), at `to` once it is over.
    fn at(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.start).as_secs_f32()
            / self.duration.as_secs_f32().max(f32::EPSILON);
        if t >= 1.0 {
            return self.to;
        }
        let eased = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * eased
    }

    fn over(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.duration
    }
}

/// How long a glide over `lines` lines takes: 60 ms and 15 ms a line, at most 150 ms.
pub(crate) fn glide_duration(lines: f32) -> Duration {
    (Duration::from_millis(60) + Duration::from_micros((lines.abs() * 15_000.0) as u64))
        .min(LONGEST)
}

/// The scroll position of one view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Scroll {
    /// Pixels from the start of the content to the top of the box, as shown.
    y: f32,
    /// The first line at the target: the core's first line as last reconciled.
    line: usize,
    /// The line height `y` is in.
    line_h: f32,
    glide: Option<Glide>,
}

impl Scroll {
    /// At rest with `line` at the top.
    pub fn at_line(line: usize, line_h: f32) -> Scroll {
        Scroll {
            y: line as f32 * line_h,
            line,
            line_h,
            glide: None,
        }
    }

    /// Pixels from the start of the content to the top of the box, as shown.
    pub fn y(&self) -> f32 {
        self.y
    }

    /// The first line at the target (where the core's first line is).
    #[cfg(test)]
    pub fn line(&self) -> usize {
        self.line
    }

    /// The first line shown and how many pixels of it are above the box.
    pub fn shown(&self) -> (usize, f32) {
        split(self.y, self.line_h)
    }

    #[cfg(test)]
    pub fn gliding(&self) -> bool {
        self.glide.is_some()
    }

    /// Move by `pixels` (positive: towards the end), from where the view is shown, kept
    /// between 0 and `max`. A glide under way ends where it is. Returns the first line now
    /// shown, which is the new target line: the core's first line is to be moved there.
    pub fn by_pixels(&mut self, pixels: f32, max: f32) -> usize {
        self.glide = None;
        self.y = (self.y + pixels).clamp(0.0, max.max(0.0));
        self.line = self.shown().0;
        self.line
    }

    /// The view rests on `line` exactly (the core's first line could not follow the
    /// pixels there, or the view was reset).
    pub fn snap(&mut self, line: usize) {
        *self = Scroll::at_line(line, self.line_h);
    }

    /// The core's first line is `line` and a line is `line_h` pixels; the box holds `rows`
    /// lines. If `line` is not the target, glide there from where the view is shown,
    /// starting at `now`: a glide of more than two boxes starts two boxes short of it. A
    /// change of line height puts the view on `line` at once.
    pub fn follow(&mut self, line: usize, line_h: f32, rows: usize, now: Instant) {
        if line_h != self.line_h {
            *self = Scroll::at_line(line, line_h);
            return;
        }
        if line == self.line {
            return;
        }
        self.line = line;
        let to = line as f32 * line_h;
        let reach = 2.0 * rows.max(1) as f32 * line_h;
        let from = self.y.clamp(to - reach, to + reach);
        let lines = (to - from) / line_h.max(1.0);
        self.glide = Some(Glide {
            from,
            to,
            start: now,
            duration: glide_duration(lines),
        });
        self.y = from;
    }

    /// The content above the view grew by `rows` lines (fewer when negative) without the
    /// view moving: the same pixels are shown at a position that many lines further on,
    /// gliding as it was (EN-0008, rows estimated and then counted).
    pub fn shift(&mut self, rows: i64) {
        let by = rows as f32 * self.line_h;
        self.y = (self.y + by).max(0.0);
        self.line = (self.line as i64 + rows).max(0) as usize;
        if let Some(glide) = &mut self.glide {
            glide.from += by;
            glide.to += by;
        }
    }

    /// Bring a glide to where it is at `now`; a glide that is over ends. A glide is never
    /// shown at its very start: the first frame after the key is a frame into it. Returns
    /// when the next frame is due while the view is still gliding: a frame after this one.
    pub fn advance(&mut self, now: Instant) -> Option<Instant> {
        let glide = self.glide?;
        let now = now.max(glide.start + FRAME);
        self.y = glide.at(now);
        if glide.over(now) {
            self.glide = None;
        }
        self.glide.map(|_| now + FRAME)
    }
}

/// `y` pixels as a first line and the pixels of it above the box. A position a hair below
/// a line (rounding) counts as that line.
pub(crate) fn split(y: f32, line_h: f32) -> (usize, f32) {
    if line_h <= 0.0 || y <= 0.0 {
        return (0, 0.0);
    }
    let lines = y / line_h;
    let mut line = lines.floor();
    if lines - line > 1.0 - 1e-4 {
        line += 1.0;
    }
    let offset = (y - line * line_h).max(0.0);
    (line as usize, if offset < 1e-3 { 0.0 } else { offset })
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: f32 = 33.0;

    #[test]
    fn a_position_splits_into_a_line_and_the_pixels_above_the_box() {
        assert_eq!(split(0.0, H), (0, 0.0));
        assert_eq!(split(10.0, H), (0, 10.0));
        assert_eq!(split(33.0, H), (1, 0.0));
        assert_eq!(split(70.0, H), (2, 4.0));
        assert_eq!(split(-5.0, H), (0, 0.0));
        // Rounding just under a line is that line.
        assert_eq!(split(3.0 * H - 1e-5, H), (3, 0.0));
    }

    #[test]
    fn pixels_cross_lines_where_the_offset_passes_a_line() {
        let mut s = Scroll::at_line(0, H);
        assert_eq!(s.by_pixels(20.0, 1000.0), 0);
        assert_eq!(s.shown(), (0, 20.0));
        assert_eq!(s.by_pixels(20.0, 1000.0), 1, "40 px is past the first line");
        assert_eq!(s.shown(), (1, 7.0));
        assert_eq!(s.by_pixels(-8.0, 1000.0), 0, "back above it");
        assert_eq!(s.shown(), (0, 32.0));
        assert_eq!(s.line(), 0);
        // A big step crosses several.
        assert_eq!(s.by_pixels(100.0, 1000.0), 4);
        assert_eq!(s.shown(), (4, 0.0));
    }

    #[test]
    fn pixels_stop_at_the_start_and_at_the_end() {
        let mut s = Scroll::at_line(0, H);
        assert_eq!(s.by_pixels(-50.0, 1000.0), 0);
        assert_eq!(s.y(), 0.0);
        let max = 10.0 * H;
        assert_eq!(s.by_pixels(5000.0, max), 10);
        assert_eq!(s.shown(), (10, 0.0));
    }

    // spec: engine/rendering#R55
    #[test]
    fn a_new_line_from_the_core_glides_there_with_an_ease_out() {
        let t0 = Instant::now();
        let mut s = Scroll::at_line(0, H);
        s.follow(0, H, 40, t0);
        assert!(!s.gliding(), "the same line is no glide");
        s.follow(20, H, 40, t0);
        assert!(s.gliding());
        assert_eq!(s.line(), 20);
        // The first frame is a frame in: it has moved, not arrived.
        assert!(s.advance(t0).is_some());
        let first = s.y();
        assert!(first > 0.0 && first < 20.0 * H, "{first}");
        // Ease-out: the first half of the time covers more than half the way.
        let duration = glide_duration(20.0);
        s.advance(t0 + duration / 2);
        assert!(s.y() > 10.0 * H, "{}", s.y());
        assert!(s.advance(t0 + duration).is_none());
        assert_eq!(s.shown(), (20, 0.0));
    }

    // spec: engine/rendering#R55
    #[test]
    fn a_glide_interrupted_goes_on_from_where_it_is_shown() {
        let t0 = Instant::now();
        let mut s = Scroll::at_line(0, H);
        s.follow(10, H, 40, t0);
        s.advance(t0 + Duration::from_millis(30));
        let mid = s.y();
        s.follow(20, H, 40, t0 + Duration::from_millis(30));
        assert_eq!(s.y(), mid, "no jump when the target moves");
        // The trackpad takes over from where it is shown, too.
        s.by_pixels(1.0, 10_000.0);
        assert!(!s.gliding());
        assert_eq!(s.y(), mid + 1.0);
    }

    // spec: engine/rendering#R55
    #[test]
    fn a_long_jump_glides_only_the_last_two_boxes() {
        let t0 = Instant::now();
        let mut s = Scroll::at_line(0, H);
        s.follow(5000, H, 40, t0);
        assert_eq!(s.y(), (5000 - 80) as f32 * H);
        assert_eq!(glide_duration(80.0), LONGEST);
    }

    // spec: engine/rendering#R55
    #[test]
    fn a_new_line_height_rests_on_the_line() {
        let t0 = Instant::now();
        let mut s = Scroll::at_line(3, H);
        s.by_pixels(10.0, 1000.0);
        s.follow(3, 16.0, 40, t0);
        assert_eq!(s.shown(), (3, 0.0));
        assert!(!s.gliding());
    }
}
