//! Windows: windows, workspaces, popups and the theme.

use super::*;

/// # Windows
///
/// Windows, workspaces, popups and the theme.
impl Ed<'_> {
    /// The share of its frame's window area a window has along `axis`, from 0 to 1: its
    /// width for [`Axis::Columns`], its height for [`Axis::Rows`]. It changes only when the
    /// windows' splits or sizes do, whatever the frame's size (API 29).
    pub fn window_share(&self, window: WindowId, axis: Axis) -> Option<f64> {
        self.core()
            .window_rect(window)
            .map(|rect| rect.extent(axis))
    }

    /// [`Ed::fit_window_to_buffer`] along the axis of `window`'s split, between the bounds
    /// `bounds` gives for that axis, its lines and columns and its share, unless the owner
    /// has resized the window since it was last fitted so (R38). Returns whether it was
    /// fitted.
    pub fn fit_window_unless_resized(
        &mut self,
        window: WindowId,
        bounds: impl FnOnce(Axis, (usize, usize), f64) -> (usize, usize),
    ) -> bool {
        self.core_mut().fit_window_unless_resized(window, bounds)
    }

    /// Define a segment of the mode line for this package (decision 0150): `name`, unique;
    /// its `place`; `order` among the segments of its place, lower first; `priority`, how
    /// long it stays in a narrow window, lower going first (the version control branch 20,
    /// the project 30, most of the right end 40, diagnostics 110); and `show`, what it shows
    /// for a buffer, asked each frame, so it reads what the package keeps and does no I/O.
    /// It goes when the package is disabled.
    pub fn define_mode_line_segment(
        &mut self,
        name: &'static str,
        place: crate::mode_line::SegmentPlace,
        order: i32,
        priority: i32,
        show: crate::mode_line::SegmentFn,
    ) {
        let show: edom_core::SegmentFn = Arc::new(move |editor: &Editor, buffer: BufferId| {
            crate::ed::with_shared(editor, |ed| show(ed, buffer))
        });
        self.core_mut()
            .define_mode_line_segment(edom_core::ModeLineSegment::new(
                name, place, order, priority, show,
            ))
    }
}
