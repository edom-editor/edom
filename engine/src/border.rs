//! Dragging the borders between windows with the mouse (decision 0023).
//!
//! A border is the line between two children of a split, as the last frame drew them:
//! the divider between windows side by side, or the bottom of the upper window's mode line
//! for windows one above the other. A press within [`BORDER_ZONE`] of one starts a drag;
//! each movement of the pointer then runs the core's `move-window-edge` with the place the
//! pointer asks for, so the layout follows the pointer in the next frame and the change is
//! an ordinary window command. A second press on the same border within [`DOUBLE_CLICK`]
//! runs `balance-window-edge` instead.
//!
//! Nothing here keeps a rectangle between frames except the two sides of the border being
//! dragged, whose outer ends do not move while it is dragged.

use std::time::{Duration, Instant};

use edom_core::{Axis, Editor, KeyOutcome, Value, WindowId, WindowLayout};

use crate::windows::WindowFrame;

/// Pixels either side of a border, at scale 1, in which a press takes the border.
pub const BORDER_ZONE: f32 = 3.0;

/// A drag leaves every window at least this many text lines (and its mode line) high
/// and this many columns wide.
pub const MIN_LINES: usize = 2;
pub const MIN_COLUMNS: usize = 8;

/// A second press on the same border this soon after the first is a double click.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// What the pointer looks like where it is ([`crate::Engine::pointer_at`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pointer {
    /// Whatever the host shows elsewhere.
    #[default]
    Default,
    /// Over, or dragging, a border between windows side by side.
    ColResize,
    /// Over, or dragging, a border between windows one above the other.
    RowResize,
    /// Over a part of a mode line or a mark of the row of workspaces that a click runs a
    /// command for (decision 0022).
    Hand,
}

impl Pointer {
    fn of(axis: Axis) -> Pointer {
        match axis {
            Axis::Columns => Pointer::ColResize,
            Axis::Rows => Pointer::RowResize,
        }
    }
}

/// A border between two children of a split, as the last frame drew it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    /// The last window before the border: the border is this window's trailing edge along
    /// `axis` (its right edge for columns, its bottom edge for rows).
    pub window: WindowId,
    pub axis: Axis,
    /// Where the border is along `axis`, in frame pixels: the middle of what lies between
    /// the two sides (the divider, for columns).
    pub at: f32,
    /// Where it starts and ends across `axis`, in frame pixels.
    pub across: (f32, f32),
    /// Where the side before it starts and the side after it ends along `axis`, in frame
    /// pixels, and the pixels between the two sides.
    start: f32,
    end: f32,
    gap: f32,
    /// The same two ends in the unit square.
    unit: (f64, f64),
}

/// A rectangle by its ends: x0, y0, x1, y1.
type Span = (f32, f32, f32, f32);

fn start(span: Span, axis: Axis) -> f32 {
    match axis {
        Axis::Columns => span.0,
        Axis::Rows => span.1,
    }
}

fn end(span: Span, axis: Axis) -> f32 {
    match axis {
        Axis::Columns => span.2,
        Axis::Rows => span.3,
    }
}

fn union(a: Option<Span>, b: Span) -> Span {
    match a {
        None => b,
        Some(a) => (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)),
    }
}

/// A node of the layout as the frame drew it: its pixels, its place in the unit square
/// and its last window.
struct Drawn {
    span: Span,
    unit: edom_core::Rect,
    last: WindowId,
}

fn walk(node: &WindowLayout<'_>, frames: &[WindowFrame], out: &mut Vec<Border>) -> Option<Drawn> {
    match node {
        WindowLayout::Window(view) => {
            let frame = frames.iter().find(|frame| frame.window == view.id)?;
            let r = frame.rect;
            let span = (
                r.x as f32,
                r.y as f32,
                (r.x + r.width) as f32,
                (r.y + r.height) as f32,
            );
            Some(Drawn {
                span,
                unit: view.rect,
                last: view.id,
            })
        }
        WindowLayout::Split {
            axis,
            rect,
            children,
        } => {
            let drawn: Vec<Option<Drawn>> =
                children.iter().map(|c| walk(&c.1, frames, out)).collect();
            let span = drawn
                .iter()
                .flatten()
                .fold(None, |acc, d| Some(union(acc, d.span)))?;
            let across = match axis {
                Axis::Columns => (span.1, span.3),
                Axis::Rows => (span.0, span.2),
            };
            for pair in drawn.windows(2) {
                let (Some(before), Some(after)) = (&pair[0], &pair[1]) else {
                    continue;
                };
                let (before_end, after_start) = (end(before.span, *axis), start(after.span, *axis));
                out.push(Border {
                    window: before.last,
                    axis: *axis,
                    at: (before_end + after_start) / 2.0,
                    across,
                    start: start(before.span, *axis),
                    end: end(after.span, *axis),
                    gap: (after_start - before_end).max(0.0),
                    unit: (
                        before.unit.start(*axis),
                        after.unit.start(*axis) + after.unit.extent(*axis),
                    ),
                });
            }
            let last = drawn.iter().rev().flatten().next()?.last;
            Some(Drawn {
                span,
                unit: *rect,
                last,
            })
        }
    }
}

/// Every border of `layout` as `frames` drew it, inner splits before the splits around
/// them.
pub(crate) fn borders(layout: &WindowLayout<'_>, frames: &[WindowFrame]) -> Vec<Border> {
    let mut out = Vec::new();
    walk(layout, frames, &mut out);
    out
}

/// The border whose zone holds (`x`, `y`): `zone` pixels either side of it, besides what
/// lies between its two sides. The nearest wins.
pub(crate) fn border_at(borders: &[Border], x: f32, y: f32, zone: f32) -> Option<Border> {
    borders
        .iter()
        .filter_map(|border| {
            let (along, across) = match border.axis {
                Axis::Columns => (x, y),
                Axis::Rows => (y, x),
            };
            let distance = (along - border.at).abs();
            let inside = across >= border.across.0 && across < border.across.1;
            (inside && distance <= zone + border.gap / 2.0).then_some((distance, *border))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, border)| border)
}

impl Border {
    /// The pixels the two sides share, the gap between them left out.
    fn usable(&self) -> f32 {
        (self.end - self.start - self.gap).max(1.0)
    }

    /// `pixels` along the axis as a share of the window area.
    fn share_of(&self, pixels: f32) -> f64 {
        f64::from(pixels / self.usable()) * (self.unit.1 - self.unit.0)
    }

    /// Where in the unit square the pointer at `along` puts the edge: the side before it
    /// `base` pixels plus a whole number of `cell`s large, so its text fills whole lines
    /// or columns.
    fn place(&self, along: f32, cell: f32, base: f32) -> f64 {
        let mut size = along - self.start - self.gap / 2.0;
        if cell >= 1.0 {
            size = base + ((size - base) / cell).round() * cell;
        }
        let fraction = f64::from((size / self.usable()).clamp(0.0, 1.0));
        self.unit.0 + fraction * (self.unit.1 - self.unit.0)
    }
}

/// The sizes a drag works in, in frame pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Cells {
    pub line: f32,
    pub column: f32,
    pub pad: f32,
    /// A mode line's height, 0 when the frame has none.
    pub mode_line: f32,
}

/// `pixels` and a pixel more, whole: the layout rounds each box to whole pixels, which can
/// cost a fraction of a cell.
fn slack(pixels: f32) -> f32 {
    pixels.ceil() + 1.0
}

impl Cells {
    /// The cell and the pixels around the text a window has along `axis`, and the least
    /// a window may be.
    fn along(&self, axis: Axis) -> (f32, f32, f32) {
        match axis {
            Axis::Rows => {
                let base = self.pad + self.mode_line;
                (self.line, base, base + slack(MIN_LINES as f32 * self.line))
            }
            Axis::Columns => {
                let base = 2.0 * self.pad;
                (
                    self.column,
                    base,
                    base + slack(MIN_COLUMNS as f32 * self.column),
                )
            }
        }
    }
}

/// A drag in progress, and the last press for telling a double click.
#[derive(Debug, Default)]
pub(crate) struct BorderDrag {
    dragging: Option<Border>,
    /// The place last asked for, in millionths, so a movement that asks for nothing new
    /// runs nothing.
    asked: Option<i64>,
    pressed: Option<(Instant, WindowId, Axis)>,
}

fn axis_name(axis: Axis) -> &'static str {
    match axis {
        Axis::Columns => "columns",
        Axis::Rows => "rows",
    }
}

fn millionths(share: f64) -> i64 {
    (share * 1e6).round() as i64
}

impl BorderDrag {
    pub fn dragging(&self) -> Option<&Border> {
        self.dragging.as_ref()
    }

    /// A press on `border` at `now`: a drag starts, or on a double click the split is
    /// balanced. Returns the outcome of the command if one ran.
    pub fn press(
        &mut self,
        editor: &mut Editor,
        border: Border,
        now: Instant,
    ) -> Option<KeyOutcome> {
        let key = (border.window, border.axis);
        let double = self.pressed.take().is_some_and(|(at, window, axis)| {
            (window, axis) == key && now.duration_since(at) <= DOUBLE_CLICK
        });
        if double {
            self.dragging = None;
            let args = vec![
                Value::Int(border.window as i64),
                Value::Str(axis_name(border.axis).to_owned()),
            ];
            return Some(editor.run_command_with_args("balance-window-edge", None, args));
        }
        self.pressed = Some((now, border.window, border.axis));
        self.dragging = Some(border);
        self.asked = None;
        editor.set_window_drag(true);
        None
    }

    /// The pointer moved to (`x`, `y`) while a border is held: move the edge there.
    /// Returns the outcome of the command if one ran.
    pub fn drag(
        &mut self,
        editor: &mut Editor,
        x: f32,
        y: f32,
        cells: Cells,
    ) -> Option<KeyOutcome> {
        let border = self.dragging?;
        let along = match border.axis {
            Axis::Columns => x,
            Axis::Rows => y,
        };
        let (cell, base, min) = cells.along(border.axis);
        let place = millionths(border.place(along, cell, base));
        if self.asked == Some(place) {
            return None;
        }
        self.asked = Some(place);
        let args = vec![
            Value::Int(border.window as i64),
            Value::Str(axis_name(border.axis).to_owned()),
            Value::Int(place),
            Value::Int(millionths(border.share_of(min))),
        ];
        Some(editor.run_command_with_args("move-window-edge", None, args))
    }

    /// The button came up. Returns whether a border was being dragged. The whole drag is
    /// one step for `winner-undo`.
    pub fn release(&mut self, editor: &mut Editor) -> bool {
        self.asked = None;
        let was = self.dragging.take().is_some();
        if was {
            editor.set_window_drag(false);
        }
        was
    }

    /// What the pointer looks like over `border`, or while dragging one.
    pub fn pointer(&self, border: Option<Border>) -> Pointer {
        self.dragging
            .or(border)
            .map_or(Pointer::Default, |border| Pointer::of(border.axis))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn border(at: f32, axis: Axis, across: (f32, f32)) -> Border {
        Border {
            window: 1,
            axis,
            at,
            across,
            start: 0.0,
            end: 201.0,
            gap: 1.0,
            unit: (0.0, 1.0),
        }
    }

    #[test]
    fn the_zone_is_a_few_pixels_either_side_and_the_nearest_border_wins() {
        let borders = [
            border(100.0, Axis::Columns, (0.0, 300.0)),
            border(150.0, Axis::Rows, (100.0, 200.0)),
        ];
        let hit = |x, y| border_at(&borders, x, y, 3.0).map(|b| b.axis);
        assert_eq!(hit(100.0, 10.0), Some(Axis::Columns));
        assert_eq!(hit(103.4, 10.0), Some(Axis::Columns));
        assert_eq!(hit(104.0, 10.0), None);
        assert_eq!(hit(100.0, 300.0), None, "past its end");
        assert_eq!(hit(150.0, 148.0), Some(Axis::Rows));
        assert_eq!(hit(150.0, 160.0), None);
        // Where the two meet, the nearer one.
        assert_eq!(hit(102.0, 150.0), Some(Axis::Rows));
        assert_eq!(hit(100.0, 152.0), Some(Axis::Columns));
    }

    #[test]
    fn a_place_snaps_to_whole_cells_after_the_padding() {
        let b = border(100.0, Axis::Columns, (0.0, 300.0));
        // 200 usable pixels: the side before gets 8 + 10 * k.
        assert!((b.place(100.5, 0.0, 0.0) - 0.5).abs() < 1e-6);
        assert!((b.place(61.5, 10.0, 8.0) - 0.29).abs() < 1e-6);
        assert!((b.place(-50.0, 10.0, 8.0)).abs() < 1e-6);
        assert!((b.place(500.0, 10.0, 8.0) - 1.0).abs() < 1e-6);
        assert!((b.share_of(20.0) - 0.1).abs() < 1e-6);
    }
}
