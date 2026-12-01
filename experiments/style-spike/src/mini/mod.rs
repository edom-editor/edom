//! A minimal engine on an edom-shaped node arena, for options 1 and 3.
//!
//! - `dom`: an arena of element and text nodes with `u32` ids that we own (the stand-in for
//!   edom's tree), filled from HTML by html5ever.
//! - `boxes`: per-node resolved style to a box tree, Taffy layout with Parley for inline
//!   content, painting into a vello scene, hit testing. Shared by both options.
//! - `hand_css`: option 3, a small hand-written CSS subset.
//! - `stylo_glue`: option 1, Stylo's element and node traits implemented on the arena.

pub mod boxes;
pub mod dom;
pub mod hand_css;
pub mod stylo_glue;
