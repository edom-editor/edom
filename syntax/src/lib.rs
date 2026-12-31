//! Syntax highlighting with tree-sitter.
//!
//! A buffer with a [`Language`] keeps a [`Syntax`]: its tree, edited with every change to the
//! text and reparsed incrementally before a frame, within a budget, or on a thread of its
//! own when the budget is not enough (`syntax.rs`). A frame asks for the [`Span`]s of the
//! lines it shows, which costs a query over those lines only (`highlight.rs`). The renderer
//! gives each [`Face`] a colour.
//!
//! Grammars are crates with their own C parsers; queries are the grammar repositories' own
//! where they have one and ours (`queries/`) where they do not. Every one is MIT or 0BSD
//! (docs/design/decisions/syntax.md).

pub mod crumbs;
mod highlight;
mod inline;
mod language;
mod syntax;

pub use highlight::{face_for_capture, Face, Span, LONG_LINE};
pub use language::Language;

/// Whether `c` is a format character that changes how the text around it is shown
/// without being seen itself: the bidirectional controls (U+061C, U+200E, U+200F,
/// U+202A to U+202E, U+2066 to U+2069) and the other characters of Unicode's general
/// category Cf in common use (soft hyphen, zero widths, word joiner, invisible operators,
/// the byte order mark, interlinear annotations, tags). SEC-0087, SEC-0101.
pub fn hides_text(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{070F}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206F}'
        | '\u{FEFF}'
        | '\u{FFF9}'..='\u{FFFB}'
        | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}
pub use syntax::{Syntax, Update, Waker};

#[cfg(test)]
mod tests;
