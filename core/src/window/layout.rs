//! The shape of a workspace's windows: a tree of splits whose leaves are windows.
//!
//! Sizes are shares. Every split divides its rectangle among its children by weights that
//! sum to 1, and the whole tree fills the unit square, so a window's rectangle and its
//! neighbours are computed here without knowing a pixel. Nothing in this file knows what a
//! window shows.

/// Names a window. Unique in an editor and never reused. Not a node id.
pub type WindowId = u64;

/// How a split arranges its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Axis {
    /// Side by side, from left to right (what `split-window-right` makes).
    Columns,
    /// One above the other, from top to bottom (what `split-window-below` makes).
    Rows,
}

/// One of the four directions on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Left,
    Down,
    Up,
    Right,
}

impl Direction {
    /// The axis of the splits whose children lie along this direction.
    pub fn axis(self) -> Axis {
        match self {
            Direction::Left | Direction::Right => Axis::Columns,
            Direction::Up | Direction::Down => Axis::Rows,
        }
    }

    /// Whether the direction goes towards later children (right, down).
    pub fn forward(self) -> bool {
        matches!(self, Direction::Right | Direction::Down)
    }

    /// `left`, `down`, `up` or `right`.
    pub fn name(self) -> &'static str {
        match self {
            Direction::Left => "left",
            Direction::Down => "down",
            Direction::Up => "up",
            Direction::Right => "right",
        }
    }
}

/// A rectangle in the unit square: the window area is `(0, 0)` to `(1, 1)`, `y` growing
/// downwards.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    /// The whole window area.
    pub const UNIT: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
    };

    /// Where the rectangle starts along `axis`: `x` for columns, `y` for rows.
    pub fn start(self, axis: Axis) -> f64 {
        match axis {
            Axis::Columns => self.x,
            Axis::Rows => self.y,
        }
    }

    /// The rectangle's size along `axis`: its width for columns, its height for rows.
    pub fn extent(self, axis: Axis) -> f64 {
        match axis {
            Axis::Columns => self.width,
            Axis::Rows => self.height,
        }
    }

    /// The part of the rectangle from `from` to `to` along `axis`.
    fn slice(self, axis: Axis, from: f64, to: f64) -> Rect {
        match axis {
            Axis::Columns => Rect {
                x: from,
                width: to - from,
                ..self
            },
            Axis::Rows => Rect {
                y: from,
                height: to - from,
                ..self
            },
        }
    }
}

/// No window is made or resized smaller than this share of the window area along the axis
/// of the split. The core knows no pixels; this keeps every window drawable.
pub(crate) const MIN_EXTENT: f64 = 0.04;

/// A tree of splits. Invariants, kept by every method: a split has at least two children,
/// its weights are positive and sum to 1, and no child of a split is a split along the same
/// axis (such a child's children are the parent's own, as in Emacs).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Layout {
    Leaf(WindowId),
    Split {
        axis: Axis,
        children: Vec<(f64, Layout)>,
    },
}

/// The rectangles of a split's children.
fn child_rects(axis: Axis, children: &[(f64, Layout)], rect: Rect) -> Vec<Rect> {
    let (start, extent) = (rect.start(axis), rect.extent(axis));
    let end = start + extent;
    let mut from = start;
    let mut sum = 0.0;
    let last = children.len().saturating_sub(1);
    children
        .iter()
        .enumerate()
        .map(|(i, (weight, _))| {
            sum += weight;
            // The last child ends where the split ends, whatever the rounding.
            let to = if i == last { end } else { start + extent * sum };
            let child = rect.slice(axis, from, to);
            from = to;
            child
        })
        .collect()
}

/// Shares for children that need at least `needs` (parts of the window area) along a split
/// of `extent`: equal shares when each child has its need in an equal share, otherwise each
/// child that needs more than an equal part of what is left gets its need and the others
/// share the rest equally (spec/core/windows.md#R21). When the needs do not fit at all, the
/// shares are in proportion to them.
pub(crate) fn fair_shares(needs: &[f64], extent: f64) -> Vec<f64> {
    let n = needs.len();
    let even = 1.0 / n as f64;
    if needs.iter().all(|need| *need <= extent * even) {
        return vec![even; n];
    }
    let total: f64 = needs.iter().sum();
    if total >= extent {
        return needs.iter().map(|need| need / total).collect();
    }
    // Fix the children that need more than an equal part of the rest until none does; at
    // most `n` rounds, and some child is always left free because the needs fit.
    let mut fixed = vec![false; n];
    let part = loop {
        let free = needs
            .iter()
            .zip(&fixed)
            .filter(|(_, f)| **f)
            .fold(extent, |left, (need, _)| left - need);
        let count = fixed.iter().filter(|f| !**f).count();
        if count == 0 {
            return needs.iter().map(|need| need / total).collect();
        }
        let part = free / count as f64;
        let mut changed = false;
        for (need, f) in needs.iter().zip(fixed.iter_mut()) {
            if !*f && *need > part {
                *f = true;
                changed = true;
            }
        }
        if !changed {
            break part;
        }
    };
    needs
        .iter()
        .zip(&fixed)
        .map(|(need, f)| if *f { need / extent } else { part / extent })
        .collect()
}

impl Layout {
    /// The least extent this subtree can have along `axis` with every window in it at
    /// least [`MIN_EXTENT`] along `axis`, its own shares free to change: the sum over a
    /// split along `axis`, the largest child's across one. Recursion is as deep as the
    /// layout, which R68 bounds.
    pub(crate) fn least(&self, axis: Axis) -> f64 {
        match self {
            Layout::Leaf(_) => MIN_EXTENT,
            Layout::Split {
                axis: split,
                children,
            } => {
                let needs = children.iter().map(|(_, child)| child.least(axis));
                if *split == axis {
                    needs.sum()
                } else {
                    needs.fold(MIN_EXTENT, f64::max)
                }
            }
        }
    }

    /// The windows in cyclic order: depth first, so from the top left to the bottom right.
    pub(crate) fn leaves(&self) -> Vec<WindowId> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut Vec<WindowId>) {
        match self {
            Layout::Leaf(id) => out.push(*id),
            Layout::Split { children, .. } => children.iter().for_each(|c| c.1.collect(out)),
        }
    }

    pub(crate) fn contains(&self, id: WindowId) -> bool {
        match self {
            Layout::Leaf(leaf) => *leaf == id,
            Layout::Split { children, .. } => children.iter().any(|c| c.1.contains(id)),
        }
    }

    /// The child indices that lead from the root to window `id`.
    fn path(&self, id: WindowId) -> Option<Vec<usize>> {
        fn find(node: &Layout, id: WindowId, path: &mut Vec<usize>) -> bool {
            match node {
                Layout::Leaf(leaf) => *leaf == id,
                Layout::Split { children, .. } => children.iter().enumerate().any(|(i, c)| {
                    path.push(i);
                    let found = find(&c.1, id, path);
                    if !found {
                        path.pop();
                    }
                    found
                }),
            }
        }
        let mut path = Vec::new();
        find(self, id, &mut path).then_some(path)
    }

    fn at(&self, path: &[usize]) -> &Layout {
        path.iter().fold(self, |node, i| match node {
            Layout::Split { children, .. } => &children[*i].1,
            Layout::Leaf(_) => node,
        })
    }

    fn at_mut(&mut self, path: &[usize]) -> &mut Layout {
        let mut node = self;
        for i in path {
            node = match node {
                Layout::Split { children, .. } => &mut children[*i].1,
                leaf @ Layout::Leaf(_) => leaf,
            };
        }
        node
    }

    /// The rectangle of the node at `path` when the root fills `rect`.
    fn rect_at(&self, path: &[usize], rect: Rect) -> Rect {
        let mut node = self;
        let mut rect = rect;
        for i in path {
            match node {
                Layout::Split { axis, children } => {
                    rect = child_rects(*axis, children, rect)[*i];
                    node = &children[*i].1;
                }
                Layout::Leaf(_) => break,
            }
        }
        rect
    }

    /// The rectangle of window `id` in the unit square.
    pub(crate) fn rect_of(&self, id: WindowId) -> Option<Rect> {
        self.path(id).map(|path| self.rect_at(&path, Rect::UNIT))
    }

    /// Every window with its rectangle in the unit square, in cyclic order.
    pub(crate) fn rects(&self) -> Vec<(WindowId, Rect)> {
        self.rects_in(Rect::UNIT)
    }

    /// Every window with its rectangle when this subtree fills `rect`, in cyclic order.
    fn rects_in(&self, rect: Rect) -> Vec<(WindowId, Rect)> {
        fn walk(node: &Layout, rect: Rect, out: &mut Vec<(WindowId, Rect)>) {
            match node {
                Layout::Leaf(id) => out.push((*id, rect)),
                Layout::Split { axis, children } => {
                    for (child, rect) in children.iter().zip(child_rects(*axis, children, rect)) {
                        walk(&child.1, rect, out);
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(self, rect, &mut out);
        out
    }

    /// The split whose border between two children is the trailing edge of window `target`
    /// along `axis` (its right edge for columns, its bottom edge for rows): the path to the
    /// split and the index of the child before the border. `None` when the window's
    /// trailing edge is the edge of the window area.
    fn edge_owner(&self, target: WindowId, axis: Axis) -> Option<(Vec<usize>, usize)> {
        let path = self.path(target)?;
        (0..path.len())
            .rev()
            .find_map(|depth| match self.at(&path[..depth]) {
                Layout::Split {
                    axis: split_axis,
                    children,
                } if *split_axis == axis && path[depth] + 1 < children.len() => {
                    Some((path[..depth].to_vec(), path[depth]))
                }
                _ => None,
            })
    }

    /// How small this subtree, filling `rect`, can be made along `axis` when it is scaled
    /// along `axis` as a whole (its own shares unchanged) and none of its windows may be
    /// smaller than `min` along `axis`.
    fn min_extent(&self, axis: Axis, rect: Rect, min: f64) -> f64 {
        let extent = rect.extent(axis);
        self.rects_in(rect)
            .iter()
            .map(|(_, leaf)| min * extent / leaf.extent(axis).max(f64::EPSILON))
            .fold(min, f64::max)
    }

    /// The axis of the split window `target` is a child of: `None` when it is the only
    /// window (or not in this layout).
    pub(crate) fn parent_axis(&self, target: WindowId) -> Option<Axis> {
        let path = self.path(target)?;
        let parent = path.len().checked_sub(1)?;
        match self.at(&path[..parent]) {
            Layout::Split { axis, .. } => Some(*axis),
            Layout::Leaf(_) => None,
        }
    }

    /// Where the trailing edge of window `target` along `axis` is, in the unit square.
    pub(crate) fn edge(&self, target: WindowId, axis: Axis) -> Option<f64> {
        let (path, index) = self.edge_owner(target, axis)?;
        let Layout::Split { children, .. } = self.at(&path) else {
            return None;
        };
        let rect = child_rects(axis, children, self.rect_at(&path, Rect::UNIT))[index];
        Some(rect.start(axis) + rect.extent(axis))
    }

    /// Move the trailing edge of window `target` along `axis` to `position` in the unit
    /// square, as dragging the border does. Only the two children of the split on either
    /// side of the border change; each keeps its own shares inside. No window on either
    /// side gets smaller than `min` (a share of the window area) along `axis` unless it
    /// already was, and then it does not get smaller still. Returns where the edge is now,
    /// or `None` when the window's trailing edge is the edge of the window area.
    pub(crate) fn set_edge(
        &mut self,
        target: WindowId,
        axis: Axis,
        position: f64,
        min: f64,
    ) -> Option<f64> {
        let (path, index) = self.edge_owner(target, axis)?;
        let rect = self.rect_at(&path, Rect::UNIT);
        let Layout::Split { children, .. } = self.at(&path) else {
            return None;
        };
        let rects = child_rects(axis, children, rect);
        let (before, after) = (rects[index], rects[index + 1]);
        let start = before.start(axis);
        let end = after.start(axis) + after.extent(axis);
        let now = before.start(axis) + before.extent(axis);
        let low = (start + children[index].1.min_extent(axis, before, min)).min(now);
        let high = (end - children[index + 1].1.min_extent(axis, after, min)).max(now);
        let at = if position.is_finite() {
            position.clamp(low, high)
        } else {
            now
        };
        let Layout::Split { children, .. } = self.at_mut(&path) else {
            return None;
        };
        let pair = children[index].0 + children[index + 1].0;
        let first = pair * (at - start) / (end - start);
        if first > 0.0 && first < pair {
            children[index].0 = first;
            children[index + 1].0 = pair - first;
        }
        Some(at)
    }

    /// Give the children of the split that owns the trailing edge of window `target` along
    /// `axis` equal shares. Splits inside them keep theirs, so a child whose windows would
    /// then be under [`MIN_EXTENT`] gets what keeps them at it ([`fair_shares`]). Returns
    /// whether there is such a split.
    pub(crate) fn balance_edge(&mut self, target: WindowId, axis: Axis) -> bool {
        let Some((path, _)) = self.edge_owner(target, axis) else {
            return false;
        };
        let rect = self.rect_at(&path, Rect::UNIT);
        if let Layout::Split { children, .. } = self.at_mut(&path) {
            let needs: Vec<f64> = children
                .iter()
                .zip(child_rects(axis, children, rect))
                .map(|((_, child), r)| child.min_extent(axis, r, MIN_EXTENT))
                .collect();
            for (child, share) in children
                .iter_mut()
                .zip(fair_shares(&needs, rect.extent(axis)))
            {
                child.0 = share;
            }
        }
        true
    }

    /// Restore the invariants after a structural change.
    pub(crate) fn normalise(&mut self) {
        let Layout::Split { axis, children } = self else {
            return;
        };
        let mut flat = Vec::with_capacity(children.len());
        for (weight, mut child) in std::mem::take(children) {
            child.normalise();
            match child {
                Layout::Split {
                    axis: inner,
                    children: grandchildren,
                } if inner == *axis => {
                    flat.extend(grandchildren.into_iter().map(|(w, c)| (w * weight, c)));
                }
                other => flat.push((weight, other)),
            }
        }
        let total: f64 = flat.iter().map(|c| c.0).sum();
        for child in &mut flat {
            child.0 /= total;
        }
        if flat.len() == 1 {
            *self = flat.pop().expect("one child").1;
        } else {
            *children = flat;
        }
    }

    /// Give window `target` a new neighbour `new` along `axis`, before it (left, above) or
    /// after it. The new window gets `share` of the target's space. If the target is a child
    /// of a split along `axis`, the new window becomes its sibling there.
    pub(crate) fn split(
        &mut self,
        target: WindowId,
        axis: Axis,
        new: WindowId,
        before: bool,
        share: f64,
    ) -> bool {
        let Some(path) = self.path(target) else {
            return false;
        };
        if let Some((last, parent)) = path.split_last() {
            if let Layout::Split {
                axis: parent_axis,
                children,
            } = self.at_mut(parent)
            {
                if *parent_axis == axis {
                    let weight = children[*last].0;
                    children[*last].0 = weight * (1.0 - share);
                    let at = if before { *last } else { *last + 1 };
                    children.insert(at, (weight * share, Layout::Leaf(new)));
                    return true;
                }
            }
        }
        let (old, new) = (
            (1.0 - share, Layout::Leaf(target)),
            (share, Layout::Leaf(new)),
        );
        *self.at_mut(&path) = Layout::Split {
            axis,
            children: if before {
                vec![new, old]
            } else {
                vec![old, new]
            },
        };
        true
    }

    /// Take window `target` out. Its space goes to the sibling before it, or to the one
    /// after it when it was the first. Fails for the only window.
    pub(crate) fn remove(&mut self, target: WindowId) -> bool {
        self.remove_then(target, false)
    }

    /// [`Layout::remove`]; with `balance`, the split the window was in is balanced
    /// afterwards, with everything below it, as `evil-window-delete` does.
    pub(crate) fn remove_then(&mut self, target: WindowId, balance: bool) -> bool {
        let Some(path) = self.path(target) else {
            return false;
        };
        let Some((last, parent)) = path.split_last() else {
            return false;
        };
        let rect = self.rect_at(parent, Rect::UNIT);
        let parent = self.at_mut(parent);
        if let Layout::Split { children, .. } = parent {
            let (weight, _) = children.remove(*last);
            children[last.saturating_sub(1)].0 += weight;
        }
        if balance {
            parent.balance_in(rect);
        }
        self.normalise();
        true
    }

    /// Give the children of every split equal shares, but no window less than
    /// [`MIN_EXTENT`] along any split's axis where the area holds that ([`fair_shares`],
    /// spec/core/windows.md#R21).
    pub(crate) fn balance(&mut self) {
        self.balance_in(Rect::UNIT);
    }

    /// [`Layout::balance`] for this subtree filling `rect` of the window area.
    fn balance_in(&mut self, rect: Rect) {
        if let Layout::Split { axis, children } = self {
            let needs: Vec<f64> = children.iter().map(|(_, c)| c.least(*axis)).collect();
            for (child, share) in children
                .iter_mut()
                .zip(fair_shares(&needs, rect.extent(*axis)))
            {
                child.0 = share;
            }
            for (child, r) in child_rects(*axis, children, rect)
                .into_iter()
                .zip(children.iter_mut())
            {
                r.1.balance_in(child);
            }
        }
    }

    /// Balance the split that holds window `target` directly, and everything below it.
    pub(crate) fn balance_parent(&mut self, target: WindowId) {
        if let Some(path) = self.path(target) {
            if let Some((_, parent)) = path.split_last() {
                let rect = self.rect_at(parent, Rect::UNIT);
                self.at_mut(parent).balance_in(rect);
            }
        }
    }

    /// The window next to `target` in `direction`. `at` picks among several: it is a
    /// coordinate in the unit square along the other axis (a `y` when moving left or right),
    /// and the neighbour whose side covers it wins. `None` at the edge of the window area.
    pub(crate) fn neighbour(
        &self,
        target: WindowId,
        direction: Direction,
        at: f64,
    ) -> Option<WindowId> {
        let path = self.path(target)?;
        let axis = direction.axis();
        // The innermost split along the direction in which the window is not at the edge.
        for depth in (0..path.len()).rev() {
            let Layout::Split {
                axis: split_axis,
                children,
            } = self.at(&path[..depth])
            else {
                continue;
            };
            if *split_axis != axis {
                continue;
            }
            let index = path[depth];
            let next = if direction.forward() {
                Some(index + 1).filter(|i| *i < children.len())
            } else {
                index.checked_sub(1)
            };
            let Some(next) = next else {
                continue;
            };
            let rect = self.rect_at(&path[..depth], Rect::UNIT);
            let rect = child_rects(axis, children, rect)[next];
            return Some(children[next].1.nearest(rect, direction, at));
        }
        None
    }

    /// The window reached first when entering the whole window area going in `direction`
    /// at coordinate `at` (along the other axis, in the unit square).
    pub(crate) fn entry(&self, direction: Direction, at: f64) -> WindowId {
        self.nearest(Rect::UNIT, direction, at)
    }

    /// The window of this subtree that is reached first when entering it going in
    /// `direction` at coordinate `at`.
    fn nearest(&self, rect: Rect, direction: Direction, at: f64) -> WindowId {
        match self {
            Layout::Leaf(id) => *id,
            Layout::Split { axis, children } => {
                let rects = child_rects(*axis, children, rect);
                let index = if *axis == direction.axis() {
                    // Entering from the left meets the first column, from the right the last.
                    if direction.forward() {
                        0
                    } else {
                        children.len() - 1
                    }
                } else {
                    rects
                        .iter()
                        .position(|r| at < r.start(*axis) + r.extent(*axis))
                        .unwrap_or(children.len() - 1)
                };
                children[index].1.nearest(rects[index], direction, at)
            }
        }
    }

    /// Change the size of window `target` along `axis` by `delta` (a share of the window
    /// area; negative shrinks). The space comes from, or goes to, its siblings in the
    /// innermost split along `axis`: the ones after it first. No window gets smaller than
    /// [`MIN_EXTENT`], nor the windows inside a sibling, which shrinks as a whole
    /// (spec/core/windows.md#R21); a window already smaller is not made smaller still.
    /// Returns the change made, or `None` when the window spans the window area along
    /// `axis`.
    pub(crate) fn resize(&mut self, target: WindowId, axis: Axis, delta: f64) -> Option<f64> {
        let path = self.path(target)?;
        let depth = (0..path.len()).rev().find(
            |depth| matches!(self.at(&path[..*depth]), Layout::Split { axis: a, .. } if *a == axis),
        )?;
        let rect = self.rect_at(&path[..depth], Rect::UNIT);
        let extent = rect.extent(axis);
        let index = path[depth];
        let Layout::Split { children, .. } = self.at_mut(&path[..depth]) else {
            return None;
        };
        // Each child's least share: what keeps its smallest window at MIN_EXTENT when the
        // child is scaled along `axis` as a whole.
        let min: Vec<f64> = children
            .iter()
            .zip(child_rects(axis, children, rect))
            .map(|((_, child), r)| child.min_extent(axis, r, MIN_EXTENT) / extent)
            .collect();
        let wanted = delta / extent;
        if wanted >= 0.0 {
            let mut left = wanted;
            let order: Vec<usize> = (index + 1..children.len())
                .chain((0..index).rev())
                .collect();
            for other in order {
                let take = (children[other].0 - min[other]).max(0.0).min(left);
                children[other].0 -= take;
                children[index].0 += take;
                left -= take;
            }
            Some((wanted - left) * extent)
        } else {
            let give = (children[index].0 - min[index]).max(0.0).min(-wanted);
            let other = if index + 1 < children.len() {
                index + 1
            } else {
                index - 1
            };
            children[index].0 -= give;
            children[other].0 += give;
            Some(-give * extent)
        }
    }

    /// Exchange the places of two windows.
    pub(crate) fn swap(&mut self, a: WindowId, b: WindowId) {
        match self {
            Layout::Leaf(id) if *id == a => *id = b,
            Layout::Leaf(id) if *id == b => *id = a,
            Layout::Leaf(_) => {}
            Layout::Split { children, .. } => children.iter_mut().for_each(|c| c.1.swap(a, b)),
        }
    }

    /// Move every window one place on in cyclic order (`forward`), or one place back. The
    /// places keep their sizes.
    pub(crate) fn rotate(&mut self, forward: bool) {
        fn refill(node: &mut Layout, ids: &mut impl Iterator<Item = WindowId>) {
            match node {
                Layout::Leaf(id) => *id = ids.next().expect("as many ids as leaves"),
                Layout::Split { children, .. } => {
                    children.iter_mut().for_each(|c| refill(&mut c.1, ids));
                }
            }
        }
        let mut ids = self.leaves();
        if forward {
            ids.rotate_right(1);
        } else {
            ids.rotate_left(1);
        }
        refill(self, &mut ids.into_iter());
    }

    /// Take window `target` out and give it the whole of one side of the window area, the
    /// other windows keeping their arrangement in the rest. Then balance everything, as
    /// evil does. Fails for the only window.
    pub(crate) fn move_to_edge(&mut self, target: WindowId, direction: Direction) -> bool {
        if !self.remove(target) {
            return false;
        }
        let rest = std::mem::replace(self, Layout::Leaf(target));
        let (moved, rest) = ((0.5, Layout::Leaf(target)), (0.5, rest));
        *self = Layout::Split {
            axis: direction.axis(),
            children: if direction.forward() {
                vec![rest, moved]
            } else {
                vec![moved, rest]
            },
        };
        self.normalise();
        self.balance();
        true
    }

    /// Check the invariants.
    #[cfg(test)]
    pub(crate) fn check(&self) -> Result<(), String> {
        let Layout::Split { axis, children } = self else {
            return Ok(());
        };
        if children.len() < 2 {
            return Err(format!("a split with {} children", children.len()));
        }
        let total: f64 = children.iter().map(|c| c.0).sum();
        if (total - 1.0).abs() > 1e-9 {
            return Err(format!("weights sum to {total}"));
        }
        for (weight, child) in children {
            if *weight <= 0.0 || weight.is_nan() {
                return Err(format!("weight {weight}"));
            }
            if matches!(child, Layout::Split { axis: inner, .. } if inner == axis) {
                return Err("a split inside a split along the same axis".to_owned());
            }
            child.check()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// ```text
    /// +-----+-----------+
    /// |     |     2     |
    /// |  1  +-----+-----+
    /// |     |  3  |  4  |
    /// +-----+-----+-----+
    /// |        5        |
    /// +-----------------+
    /// ```
    /// Rows 0.75 / 0.25; the top is columns 0.4 / 0.6; its right part is rows 0.5 / 0.5; the
    /// lower of those is columns 0.5 / 0.5.
    fn sample() -> Layout {
        let mut layout = Layout::Leaf(1);
        assert!(layout.split(1, Axis::Rows, 5, false, 0.25));
        assert!(layout.split(1, Axis::Columns, 2, false, 0.6));
        assert!(layout.split(2, Axis::Rows, 3, false, 0.5));
        assert!(layout.split(3, Axis::Columns, 4, false, 0.5));
        layout.check().unwrap();
        layout
    }

    #[test]
    fn rectangles_tile_the_unit_square() {
        let layout = sample();
        assert_eq!(layout.leaves(), vec![1, 2, 3, 4, 5]);
        let rects = layout.rects();
        let area: f64 = rects.iter().map(|(_, r)| r.width * r.height).sum();
        assert!(close(area, 1.0), "{area}");
        let rect = |id| layout.rect_of(id).unwrap();
        assert_eq!(
            rect(1),
            Rect {
                x: 0.0,
                y: 0.0,
                width: 0.4,
                height: 0.75
            }
        );
        assert!(close(rect(4).x, 0.7) && close(rect(4).y, 0.375));
        assert!(close(rect(4).x + rect(4).width, 1.0));
        assert!(close(rect(5).y, 0.75) && close(rect(5).width, 1.0));
    }

    #[test]
    fn neighbours_follow_the_geometry() {
        use Direction::{Down, Left, Right, Up};
        let layout = sample();
        // From 1 to the right: 2 covers y in [0, 0.375), 3 covers [0.375, 0.75).
        assert_eq!(layout.neighbour(1, Right, 0.1), Some(2));
        assert_eq!(layout.neighbour(1, Right, 0.374), Some(2));
        assert_eq!(layout.neighbour(1, Right, 0.375), Some(3));
        assert_eq!(layout.neighbour(1, Right, 0.7), Some(3));
        // Entering a row of columns from the right meets its last column.
        assert_eq!(layout.neighbour(4, Left, 0.5), Some(3));
        assert_eq!(layout.neighbour(3, Left, 0.5), Some(1));
        assert_eq!(layout.neighbour(2, Left, 0.1), Some(1));
        assert_eq!(layout.neighbour(3, Right, 0.5), Some(4));
        // Up from the full-width window: the x decides.
        assert_eq!(layout.neighbour(5, Up, 0.2), Some(1));
        assert_eq!(layout.neighbour(5, Up, 0.5), Some(3));
        assert_eq!(layout.neighbour(5, Up, 0.9), Some(4));
        assert_eq!(layout.neighbour(2, Down, 0.5), Some(3));
        assert_eq!(layout.neighbour(2, Down, 0.8), Some(4));
        assert_eq!(layout.neighbour(4, Up, 0.8), Some(2));
        assert_eq!(layout.neighbour(4, Down, 0.8), Some(5));
        assert_eq!(layout.neighbour(1, Down, 0.2), Some(5));
        // The edges of the window area.
        assert_eq!(layout.neighbour(1, Left, 0.2), None);
        assert_eq!(layout.neighbour(1, Up, 0.2), None);
        assert_eq!(layout.neighbour(4, Right, 0.5), None);
        assert_eq!(layout.neighbour(5, Down, 0.5), None);
        assert_eq!(layout.neighbour(9, Down, 0.5), None);
    }

    #[test]
    fn splitting_along_the_parents_axis_adds_a_sibling() {
        let mut layout = Layout::Leaf(1);
        layout.split(1, Axis::Columns, 2, false, 0.5);
        layout.split(2, Axis::Columns, 3, false, 0.5);
        layout.split(1, Axis::Columns, 4, true, 0.5);
        layout.check().unwrap();
        let Layout::Split { children, .. } = &layout else {
            panic!("a split")
        };
        assert_eq!(children.len(), 4);
        assert_eq!(layout.leaves(), vec![4, 1, 2, 3]);
        let widths: Vec<f64> = layout.rects().iter().map(|r| r.1.width).collect();
        assert_eq!(widths, vec![0.25, 0.25, 0.25, 0.25]);
    }

    #[test]
    fn removing_gives_the_space_to_a_sibling_and_collapses() {
        let mut layout = sample();
        assert!(layout.remove(4));
        layout.check().unwrap();
        assert!(close(layout.rect_of(3).unwrap().width, 0.6));
        assert!(layout.remove(1));
        layout.check().unwrap();
        // 2 and 3 are now rows of the root, with 5.
        assert_eq!(layout.leaves(), vec![2, 3, 5]);
        assert!(
            matches!(&layout, Layout::Split { axis: Axis::Rows, children } if children.len() == 3)
        );
        assert!(close(layout.rect_of(2).unwrap().height, 0.375));
        assert!(layout.remove(2) && layout.remove(3));
        assert_eq!(layout, Layout::Leaf(5));
        assert!(!layout.remove(5), "the only window stays");
    }

    #[test]
    fn balancing_gives_siblings_equal_shares() {
        let mut layout = sample();
        layout.balance();
        layout.check().unwrap();
        assert!(close(layout.rect_of(5).unwrap().height, 0.5));
        assert!(close(layout.rect_of(1).unwrap().width, 0.5));
        assert!(close(layout.rect_of(4).unwrap().width, 0.25));
    }

    #[test]
    fn fair_shares_are_equal_unless_a_child_needs_more() {
        assert_eq!(fair_shares(&[0.04, 0.04], 1.0), vec![0.5, 0.5]);
        let shares = fair_shares(&[0.6, 0.04, 0.04], 1.0);
        assert!(close(shares[0], 0.6) && close(shares[1], 0.2) && close(shares[2], 0.2));
        // Needs that cannot fit: in proportion.
        let shares = fair_shares(&[0.08, 0.04], 0.1);
        assert!(close(shares[0], 2.0 / 3.0) && close(shares[1], 1.0 / 3.0));
    }

    /// Rows: 1 above a columns split of 2 and a stack of 13 rows (3 to 15). Equal shares
    /// would leave the 13 rows 0.5 / 13 high, under 0.04 (R21).
    fn deep_rows() -> Layout {
        let mut layout = Layout::Leaf(1);
        assert!(layout.split(1, Axis::Rows, 2, false, 0.6));
        assert!(layout.split(2, Axis::Columns, 3, false, 0.5));
        for id in 4..16 {
            assert!(layout.split(id - 1, Axis::Rows, id, false, 1.0 / 13.0));
        }
        layout.balance_parent(3);
        layout.check().unwrap();
        layout
    }

    // spec: core/windows#R21
    #[test]
    fn balancing_keeps_windows_in_nested_splits_at_the_minimum() {
        let mut layout = deep_rows();
        layout.balance();
        layout.check().unwrap();
        for (id, rect) in layout.rects() {
            assert!(rect.height >= MIN_EXTENT - 1e-9, "{id}: {rect:?}");
        }
        // 1 gets the rest.
        assert!(close(
            layout.rect_of(1).unwrap().height,
            1.0 - 13.0 * MIN_EXTENT
        ));
        // The edge between 1 and the rest balances the same way.
        let mut layout = deep_rows();
        assert!(layout.balance_edge(1, Axis::Rows));
        for (id, rect) in layout.rects() {
            assert!(rect.height >= MIN_EXTENT - 1e-9, "{id}: {rect:?}");
        }
    }

    // spec: core/windows#R21
    #[test]
    fn resizing_does_not_squeeze_the_windows_inside_a_sibling() {
        // 1 above 2, and 2 a columns split whose right half holds two rows: growing 1
        // shrinks 2's half as a whole, and stops when its rows are MIN_EXTENT high.
        let mut layout = Layout::Leaf(1);
        assert!(layout.split(1, Axis::Rows, 2, false, 0.5));
        assert!(layout.split(2, Axis::Columns, 3, false, 0.5));
        assert!(layout.split(3, Axis::Rows, 4, false, 0.5));
        layout.resize(1, Axis::Rows, 1.0).unwrap();
        layout.check().unwrap();
        assert!(close(layout.rect_of(4).unwrap().height, MIN_EXTENT));
        assert!(close(layout.rect_of(2).unwrap().height, 2.0 * MIN_EXTENT));
    }

    #[test]
    fn resizing_takes_from_the_siblings_and_stops_at_the_minimum() {
        let mut layout = sample();
        // 1 grows to the right at the cost of the column that holds 2, 3 and 4.
        assert!(close(layout.resize(1, Axis::Columns, 0.1).unwrap(), 0.1));
        assert!(close(layout.rect_of(1).unwrap().width, 0.5));
        assert!(close(layout.rect_of(2).unwrap().width, 0.5));
        // 4's height is that of the lower row inside the right column.
        assert!(close(layout.resize(4, Axis::Rows, -0.075).unwrap(), -0.075));
        assert!(close(layout.rect_of(4).unwrap().height, 0.3));
        assert!(close(layout.rect_of(2).unwrap().height, 0.45));
        // Growing without bound leaves the others their minimum: the top row shrinks as a
        // whole until 3, 0.4 of its height, is MIN_EXTENT high (R21).
        let grown = layout.resize(5, Axis::Rows, 5.0).unwrap();
        assert!(grown > 0.0);
        assert!(close(layout.rect_of(3).unwrap().height, MIN_EXTENT));
        assert!(close(layout.rect_of(1).unwrap().height, MIN_EXTENT / 0.4));
        layout.check().unwrap();
        // 5 spans the width: there is nothing to resize against.
        assert_eq!(layout.resize(5, Axis::Columns, 0.1), None);
    }

    #[test]
    fn dragging_an_edge_moves_only_the_border_of_the_split_that_owns_it() {
        let mut layout = sample();
        // 1's right edge is the border of the top row's columns: 1 | (2, 3, 4).
        assert!(close(layout.edge(1, Axis::Columns).unwrap(), 0.4));
        assert!(close(
            layout.set_edge(1, Axis::Columns, 0.55, 0.05).unwrap(),
            0.55
        ));
        layout.check().unwrap();
        assert!(close(layout.rect_of(1).unwrap().width, 0.55));
        // The other side keeps its own shares: 3 and 4 still halve their row.
        assert!(close(layout.rect_of(3).unwrap().width, 0.225));
        assert!(close(layout.rect_of(4).unwrap().width, 0.225));
        // 2's bottom edge is the border inside the right column; 5 does not move.
        assert!(close(
            layout.set_edge(2, Axis::Rows, 0.2, 0.05).unwrap(),
            0.2
        ));
        assert!(close(layout.rect_of(2).unwrap().height, 0.2));
        assert!(close(layout.rect_of(5).unwrap().y, 0.75));
        // 3's right edge is the border between 3 and 4; 4's is the area's edge.
        assert!(close(
            layout.set_edge(3, Axis::Columns, 0.6, 0.05).unwrap(),
            0.6
        ));
        assert!(close(layout.rect_of(4).unwrap().width, 0.4));
        assert_eq!(layout.set_edge(4, Axis::Columns, 0.9, 0.05), None);
        assert_eq!(layout.set_edge(5, Axis::Rows, 0.9, 0.05), None);
        // 4's bottom edge is the border above 5, which is the root's.
        assert!(close(
            layout.set_edge(4, Axis::Rows, 0.6, 0.05).unwrap(),
            0.6
        ));
        assert!(close(layout.rect_of(5).unwrap().height, 0.4));
        layout.check().unwrap();
    }

    #[test]
    fn an_edge_stops_where_a_window_would_get_too_small() {
        let mut layout = sample();
        // Far to the right: 3 and 4 share the other side, so the side stops at twice the
        // minimum, not at once the minimum.
        let at = layout.set_edge(1, Axis::Columns, 2.0, 0.1).unwrap();
        assert!(close(at, 0.8), "{at}");
        assert!(close(layout.rect_of(4).unwrap().width, 0.1));
        // Far to the left: 1 keeps the minimum.
        let at = layout.set_edge(1, Axis::Columns, -1.0, 0.1).unwrap();
        assert!(close(at, 0.1), "{at}");
        assert!(close(layout.rect_of(1).unwrap().width, 0.1));
        // Upwards: 2 is half of the column above 5, so the column keeps 0.2.
        let at = layout.set_edge(1, Axis::Rows, 0.0, 0.1).unwrap();
        assert!(close(at, 0.2), "{at}");
        assert!(close(layout.rect_of(2).unwrap().height, 0.1));
        layout.check().unwrap();
        // A window already smaller than the minimum is not made smaller still, and a
        // drag the other way is not refused.
        let mut small = Layout::Leaf(1);
        small.split(1, Axis::Columns, 2, false, 0.95);
        assert!(close(
            small.set_edge(1, Axis::Columns, 0.01, 0.1).unwrap(),
            0.05
        ));
        assert!(close(
            small.set_edge(1, Axis::Columns, 0.07, 0.1).unwrap(),
            0.07
        ));
        assert!(close(
            small.set_edge(1, Axis::Columns, f64::NAN, 0.1).unwrap(),
            0.07
        ));
        small.check().unwrap();
    }

    #[test]
    fn balancing_at_an_edge_balances_that_split_only() {
        let mut layout = sample();
        layout.set_edge(3, Axis::Columns, 0.9, 0.01);
        assert!(layout.balance_edge(1, Axis::Columns));
        layout.check().unwrap();
        assert!(close(layout.rect_of(1).unwrap().width, 0.5));
        // The split inside the other side keeps its shares.
        assert!(close(layout.rect_of(4).unwrap().width, 0.5 / 6.0));
        assert!(close(layout.rect_of(5).unwrap().height, 0.25));
        assert!(!layout.balance_edge(5, Axis::Rows));
    }

    #[test]
    fn rotating_and_swapping_move_windows_between_places() {
        let mut layout = sample();
        let before: Vec<Rect> = layout.rects().iter().map(|r| r.1).collect();
        layout.rotate(true);
        assert_eq!(layout.leaves(), vec![5, 1, 2, 3, 4]);
        layout.rotate(false);
        assert_eq!(layout.leaves(), vec![1, 2, 3, 4, 5]);
        layout.swap(1, 4);
        assert_eq!(layout.leaves(), vec![4, 2, 3, 1, 5]);
        let after: Vec<Rect> = layout.rects().iter().map(|r| r.1).collect();
        assert_eq!(before, after, "the places keep their sizes");
    }

    #[test]
    fn moving_to_an_edge_keeps_the_rest_together() {
        let mut layout = sample();
        assert!(layout.move_to_edge(3, Direction::Left));
        layout.check().unwrap();
        assert_eq!(layout.leaves(), vec![3, 1, 2, 4, 5]);
        let rect = layout.rect_of(3).unwrap();
        assert!(close(rect.width, 0.5) && close(rect.height, 1.0) && close(rect.x, 0.0));
        assert!(layout.move_to_edge(3, Direction::Down));
        layout.check().unwrap();
        assert_eq!(layout.leaves(), vec![1, 2, 4, 5, 3]);
        let rect = layout.rect_of(3).unwrap();
        assert!(close(rect.width, 1.0) && close(rect.y + rect.height, 1.0));
        let mut single = Layout::Leaf(1);
        assert!(!single.move_to_edge(1, Direction::Up));
        assert_eq!(single, Layout::Leaf(1));
    }
}
