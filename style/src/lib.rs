//! CSS for the edom tree.
//!
//! [`StyleEngine`] resolves a computed style for every element of a subtree of an
//! [`edom_core::Tree`] from CSS stylesheets and `style` attributes, and keeps the result up to
//! date as the tree changes, restyling only what a change can affect. The implementation is
//! Stylo (Servo's style engine), embedded directly on edom's tree: Stylo's node and element
//! traits are implemented over the tree's read-only interface, and everything Stylo keeps per
//! node lives in a side table here, keyed by node id.
//!
//! Nothing of Stylo appears in this crate's interface. What comes out is [`ComputedStyle`]: a
//! plain struct with a [`taffy::Style`] for box layout and the handful of values a painter
//! and a text shaper need. A different style engine could stand behind the same interface
//! (the spike in `experiments/style-spike` ran its box, layout and paint code over two).
//!
//! This is the one crate in the workspace where `unsafe` is permitted, and all of it is in
//! `glue.rs`; that module's documentation lists each use and why it is sound.

mod computed;
mod glue;

pub use computed::{ComputedStyle, Display, LineHeight, Rgba, Shadow, TextAlign};
/// The layout crate whose style struct [`ComputedStyle::layout`] is.
pub use taffy;

use edom_core::{NodeId, Tree, TreeChange};

/// Where a stylesheet comes from. Author rules override user-agent rules of equal importance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Built-in defaults.
    UserAgent,
    /// The document's own sheets.
    Author,
}

/// What one call of [`StyleEngine::update`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Restyle {
    /// Elements whose style was computed again.
    pub restyled: usize,
    /// Whether everything was restyled from scratch (the first call, a new root, a new
    /// stylesheet or viewport, or a tree journal that no longer reached back far enough).
    pub full: bool,
}

/// Resolves and maintains computed styles for one document: the subtree below one element of
/// a tree. Keep one engine per document; it remembers how far it has read the tree's change
/// journal.
pub struct StyleEngine {
    inner: glue::Stylo,
    /// The tree's journal position this engine has read up to, and the root it styled.
    seen: Option<(NodeId, u64)>,
    /// Elements restyled by the last update.
    changed: Vec<NodeId>,
}

impl StyleEngine {
    /// An engine for a viewport of `width` x `height` CSS pixels, with no stylesheets.
    pub fn new(width: f32, height: f32) -> StyleEngine {
        StyleEngine {
            inner: glue::Stylo::new(width, height),
            seen: None,
            changed: Vec::new(),
        }
    }

    /// Add a stylesheet. Everything is restyled at the next update.
    pub fn add_stylesheet(&mut self, css: &str, origin: Origin) {
        self.inner.add_stylesheet(css, origin);
        self.seen = None;
    }

    /// Remove every stylesheet of `origin`. Everything is restyled at the next update.
    pub fn clear_stylesheets(&mut self, origin: Origin) {
        self.inner.clear_stylesheets(origin);
        self.seen = None;
    }

    /// Change the viewport size (what `vw`, `vh` and media queries see). Everything is
    /// restyled at the next update if the size changed.
    pub fn set_viewport(&mut self, width: f32, height: f32) {
        if self.inner.set_viewport(width, height) {
            self.seen = None;
        }
    }

    /// Bring the styles of the document rooted at element `root` up to date with `tree`.
    ///
    /// The engine reads the tree's change journal from where it left off: an attribute change
    /// invalidates exactly the elements whose selectors can be affected, an inserted subtree
    /// is styled, a removed one is forgotten, and text changes cost nothing. With nothing to
    /// do this returns after one comparison.
    pub fn update(&mut self, tree: &Tree, root: NodeId) -> Restyle {
        self.changed.clear();
        let now = tree.change_seq();
        let mut full = true;
        if let Some((seen_root, seq)) = self.seen {
            if seen_root == root {
                if seq == now {
                    return Restyle::default();
                }
                if let Some(changes) = tree.changes_since(seq) {
                    full = false;
                    let changes: Vec<&TreeChange> = changes.collect();
                    if !self.inner.note_changes(tree, root, &changes) {
                        self.seen = Some((root, now));
                        return Restyle::default();
                    }
                }
            }
        }
        if full {
            self.inner.reset(tree, root);
        }
        self.inner.resolve(tree, root, &mut self.changed);
        self.changed.sort_unstable();
        self.seen = Some((root, now));
        Restyle {
            restyled: self.changed.len(),
            full,
        }
    }

    /// The computed style of element `node`. `None` for nodes that are not elements, are
    /// outside the document, or are inside a `display: none` subtree (the element with
    /// `display: none` itself has a style).
    pub fn style(&self, node: NodeId) -> Option<&ComputedStyle> {
        self.inner.style(node)
    }

    /// The elements whose style the last [`StyleEngine::update`] computed again, by ascending
    /// id.
    pub fn restyled(&self) -> &[NodeId] {
        &self.changed
    }
}

#[cfg(test)]
mod tests;
