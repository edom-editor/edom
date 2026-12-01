//! Sections: the foldable parts of a buffer the editor writes, as in magit-section.
//!
//! A [`Section`] has a heading line, body lines and child sections, and stands for a thing
//! of the package's own type `T` (a revision, a file, a hunk, a row of a table): what the
//! commands at point act on. The buffer's text is written from a list of sections
//! ([`render`]): a folded section shows its heading only. Each line of the text knows the
//! section it belongs to, so commands find the thing at point from the line point is on.
//! [`SectionBuffer`] keeps the sections of one buffer with the folds made by hand and what
//! was written, and does what every section buffer does: write it again keeping point on
//! the section it was on, move between sections, fold, cycle (spec/packages/model.md R50 to
//! R53).

use std::collections::HashMap;

use crate::buffer::Buffer;
use edom_protocol::Value;

/// The faces sections are drawn with, as values of the `face` text property. The
/// renderer gives them colours (`petra`'s `FaceColors`).
pub mod face {
    pub const ADDED: &str = "diff-added";
    pub const REMOVED: &str = "diff-removed";
    pub const HUNK: &str = "diff-hunk-heading";
    pub const FILE: &str = "diff-file-heading";
    /// A section's heading (magit-section's `magit-section-heading`).
    pub const HEADING: &str = "section-heading";
    /// What recedes: hints, placeholders (Emacs's `shadow`).
    pub const DIM: &str = "shadow";
}

/// The text property a section buffer's faces are written in.
const FACE_PROPERTY: &str = "face";

/// One line of text with faces on runs of it (character columns).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub faces: Vec<(usize, usize, &'static str)>,
}

impl Line {
    pub fn new() -> Line {
        Line::default()
    }

    /// A line in one face, or in none.
    pub fn of(text: impl Into<String>, face: Option<&'static str>) -> Line {
        let mut line = Line::new();
        line.push(text, face);
        line
    }

    /// Add `text` at the end, in `face`.
    pub fn push(&mut self, text: impl Into<String>, face: Option<&'static str>) -> &mut Line {
        let text = text.into();
        let start = self.text.chars().count();
        let end = start + text.chars().count();
        if let Some(face) = face {
            if end > start {
                self.faces.push((start, end, face));
            }
        }
        self.text.push_str(&text);
        self
    }

    fn chars(&self) -> usize {
        self.text.chars().count()
    }
}

/// A foldable part of a buffer, standing for a `T`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section<T> {
    /// Names the section across refreshes, so that it stays folded or open.
    pub key: String,
    pub thing: T,
    pub heading: Line,
    /// Where point goes on the heading (a column): after a graph, on the name.
    pub column: usize,
    pub body: Vec<Line>,
    pub children: Vec<Section<T>>,
    /// Folded unless the buffer says otherwise.
    pub folded: bool,
    /// Not a stop for the section motions: a line of graph between changes.
    pub skip: bool,
}

impl<T> Section<T> {
    pub fn new(key: impl Into<String>, thing: T, heading: Line) -> Section<T> {
        Section {
            key: key.into(),
            thing,
            heading,
            column: 0,
            body: Vec::new(),
            children: Vec::new(),
            folded: false,
            skip: false,
        }
    }

    pub fn folded(mut self, on: bool) -> Section<T> {
        self.folded = on;
        self
    }

    fn has_content(&self) -> bool {
        !self.body.is_empty() || !self.children.is_empty()
    }
}

/// A section as written into the buffer.
#[derive(Debug, Clone)]
pub struct Node<T> {
    pub key: String,
    pub thing: T,
    pub parent: Option<usize>,
    /// The line of its heading.
    pub line: usize,
    /// The line after its last visible line.
    pub end: usize,
    pub column: usize,
    pub folded: bool,
    /// Whether it has anything to fold.
    pub content: bool,
    pub skip: bool,
}

/// The text of a buffer of sections and what each line is.
#[derive(Debug, Clone)]
pub struct Rendered<T> {
    pub text: String,
    /// Faces in character offsets of the text.
    pub faces: Vec<(usize, usize, &'static str)>,
    pub nodes: Vec<Node<T>>,
    /// For each line, the innermost node it belongs to.
    pub lines: Vec<usize>,
}

impl<T> Default for Rendered<T> {
    fn default() -> Rendered<T> {
        Rendered {
            text: String::new(),
            faces: Vec::new(),
            nodes: Vec::new(),
            lines: Vec::new(),
        }
    }
}

/// Where point was in a section buffer, to be found again after it is written anew: the
/// section's key and the line within it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    pub key: String,
    pub offset: usize,
}

impl<T> Rendered<T> {
    /// A text with no sections: `Loading…` while the first read is under way.
    pub fn placeholder(text: &str, face: Option<&'static str>) -> Rendered<T> {
        let line = Line::of(text, face);
        Rendered {
            text: line.text,
            faces: line.faces,
            ..Rendered::default()
        }
    }

    /// The innermost section on line `line`.
    pub fn node_at(&self, line: usize) -> Option<usize> {
        self.lines.get(line).or_else(|| self.lines.last()).copied()
    }

    /// The heading line of the node with `key`.
    pub fn line_of_key(&self, key: &str) -> Option<usize> {
        self.nodes.iter().find(|n| n.key == key).map(|n| n.line)
    }

    /// Whether `line` is a heading.
    pub fn is_heading(&self, line: usize) -> bool {
        self.node_at(line)
            .is_some_and(|node| self.nodes[node].line == line)
    }

    /// The node whose heading is on `line`, if one is.
    pub fn heading_at(&self, line: usize) -> Option<&Node<T>> {
        let node = &self.nodes[self.node_at(line)?];
        (node.line == line).then_some(node)
    }

    /// The things of the section on `line` and of each section it is in, innermost first.
    pub fn things_at(&self, line: usize) -> Vec<&T> {
        let mut node = self.node_at(line);
        let mut things = Vec::new();
        while let Some(n) = node {
            things.push(&self.nodes[n].thing);
            node = self.nodes[n].parent;
        }
        things
    }

    /// Where point on `line` is, as the section it is in and the line within it.
    pub fn anchor(&self, line: usize) -> Option<Anchor> {
        let node = self.nodes.get(self.node_at(line)?)?;
        Some(Anchor {
            key: node.key.clone(),
            offset: line - node.line,
        })
    }

    /// The line `anchor` stands at here: as far into its section as before, at most its
    /// last line.
    pub fn line_of_anchor(&self, anchor: &Anchor) -> Option<usize> {
        let node = self.nodes.iter().find(|n| n.key == anchor.key)?;
        Some((node.line + anchor.offset).min(node.end.saturating_sub(1)))
    }

    /// The next heading after `line` (forward) or the last before it that is a stop for
    /// the section motions.
    pub fn next_heading(&self, line: usize, forward: bool) -> Option<&Node<T>> {
        if forward {
            self.nodes.iter().find(|n| n.line > line && !n.skip)
        } else {
            self.nodes.iter().rev().find(|n| n.line < line && !n.skip)
        }
    }

    /// The next sibling of the section on `line` (forward) or the one before it.
    pub fn sibling(&self, line: usize, forward: bool) -> Option<&Node<T>> {
        let here = self.node_at(line)?;
        let parent = self.nodes[here].parent;
        if forward {
            self.nodes[here + 1..]
                .iter()
                .find(|n| n.parent == parent && !n.skip)
        } else {
            self.nodes[..here]
                .iter()
                .rev()
                .find(|n| n.parent == parent && !n.skip)
        }
    }

    /// The section a fold on `line` acts on: the one point is in, or the nearest one around
    /// it with something to fold (a line of a hunk folds the hunk).
    pub fn foldable_at(&self, line: usize) -> Option<usize> {
        let mut here = self.node_at(line)?;
        while !self.nodes[here].content {
            here = self.nodes[here].parent?;
        }
        Some(here)
    }

    /// Write the text into `leaf` with its faces, point on `line` at `column` (or at the
    /// end of the line when it is shorter), both kept within the text.
    pub fn draw(&self, leaf: &mut Buffer, line: usize, column: usize) {
        leaf.replace_all(&self.text);
        for (start, end, face) in &self.faces {
            leaf.set_prop_raw(*start, *end, FACE_PROPERTY, &Value::Str((*face).to_owned()));
        }
        let line = line.min(leaf.len_lines().saturating_sub(1));
        let pos = (leaf.line_start(line) + column).min(leaf.line_end(line));
        leaf.set_point(pos);
    }
}

/// Write `sections`, folded as `folds` says where it says anything and as each section
/// says otherwise. Lines are separated by newlines with none after the last, so that `G`
/// lands on the last line.
pub fn render<T: Clone>(sections: &[Section<T>], folds: &HashMap<String, bool>) -> Rendered<T> {
    let mut out = Rendered::default();
    let mut chars = 0;
    for section in sections {
        write(section, None, folds, &mut out, &mut chars);
    }
    if out.text.ends_with('\n') {
        out.text.pop();
    }
    out
}

fn write_line<T>(line: &Line, node: usize, out: &mut Rendered<T>, chars: &mut usize, suffix: &str) {
    for (start, end, face) in &line.faces {
        out.faces.push((*chars + start, *chars + end, face));
    }
    out.text.push_str(&line.text);
    out.text.push_str(suffix);
    out.text.push('\n');
    *chars += line.chars() + suffix.chars().count() + 1;
    out.lines.push(node);
}

fn write<T: Clone>(
    section: &Section<T>,
    parent: Option<usize>,
    folds: &HashMap<String, bool>,
    out: &mut Rendered<T>,
    chars: &mut usize,
) {
    let index = out.nodes.len();
    let folded =
        folds.get(&section.key).copied().unwrap_or(section.folded) && section.has_content();
    out.nodes.push(Node {
        key: section.key.clone(),
        thing: section.thing.clone(),
        parent,
        line: out.lines.len(),
        end: 0,
        column: section.column,
        folded,
        content: section.has_content(),
        skip: section.skip,
    });
    write_line(
        &section.heading,
        index,
        out,
        chars,
        if folded { "…" } else { "" },
    );
    if !folded {
        for line in &section.body {
            write_line(line, index, out, chars, "");
        }
        for child in &section.children {
            write(child, Some(index), folds, out, chars);
        }
    }
    out.nodes[index].end = out.lines.len();
}

/// The sections of one buffer, the folds made by hand (kept across refreshes, by key), and
/// what was written last.
#[derive(Debug, Clone)]
pub struct SectionBuffer<T> {
    pub sections: Vec<Section<T>>,
    /// Sections folded or opened by hand, by key: they stay so across refreshes.
    pub folds: HashMap<String, bool>,
    pub rendered: Rendered<T>,
}

impl<T> Default for SectionBuffer<T> {
    fn default() -> SectionBuffer<T> {
        SectionBuffer {
            sections: Vec::new(),
            folds: HashMap::new(),
            rendered: Rendered::default(),
        }
    }
}

impl<T: Clone> SectionBuffer<T> {
    /// The text of the sections as they are folded now.
    pub fn render(&self) -> Rendered<T> {
        render(&self.sections, &self.folds)
    }

    /// Fold the section a fold on `line` acts on ([`Rendered::foldable_at`]), or open it,
    /// or (`None`) toggle it. Its heading's line and column, for point, if there was one.
    pub fn fold(&mut self, line: usize, fold: Option<bool>) -> Option<(usize, usize)> {
        self.rendered.fold(&mut self.folds, line, fold)
    }

    /// magit's `magit-section-cycle-global` ([`Rendered::cycle_global`]).
    pub fn cycle_global(&mut self) {
        self.rendered.cycle_global(&mut self.folds);
    }

    /// Open the section on `line` and fold or open its children
    /// ([`Rendered::fold_children`]).
    pub fn fold_children(&mut self, line: usize, fold: bool) -> bool {
        self.rendered.fold_children(&mut self.folds, line, fold)
    }
}

impl<T> Rendered<T> {
    /// Record in `folds` that the section a fold on `line` acts on ([`Rendered::foldable_at`])
    /// is folded, or open, or (`None`) the other way from now. Its heading's line and
    /// column, for point, if there was one.
    pub fn fold(
        &self,
        folds: &mut HashMap<String, bool>,
        line: usize,
        fold: Option<bool>,
    ) -> Option<(usize, usize)> {
        let here = self.foldable_at(line)?;
        let node = &self.nodes[here];
        let folded = fold.unwrap_or(!node.folded);
        folds.insert(node.key.clone(), folded);
        Some((node.line, node.column))
    }

    /// magit's `magit-section-cycle-global`: when any section is folded, open them all;
    /// else fold every section that is not at the top.
    pub fn cycle_global(&self, folds: &mut HashMap<String, bool>) {
        let any_folded = self.nodes.iter().any(|n| n.content && n.folded);
        folds.extend(
            self.nodes
                .iter()
                .filter(|n| n.content)
                .map(|n| (n.key.clone(), !any_folded && n.parent.is_some())),
        );
    }

    /// Open the section on `line` and fold (or open) each of its children that has
    /// anything to fold. Whether there was a section.
    pub fn fold_children(
        &self,
        folds: &mut HashMap<String, bool>,
        line: usize,
        fold: bool,
    ) -> bool {
        let Some(here) = self.node_at(line) else {
            return false;
        };
        folds.insert(self.nodes[here].key.clone(), false);
        for n in &self.nodes {
            if n.parent == Some(here) && n.content {
                folds.insert(n.key.clone(), fold);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Vec<Section<()>> {
        let mut top = Section::new("top", (), Line::of("Top", Some(face::HEADING)));
        let mut file = Section::new("f", (), Line::of("file", None));
        file.body = vec![Line::of("+a", Some(face::ADDED)), Line::of("-b", None)];
        top.children.push(file);
        top.children
            .push(Section::new("g", (), Line::of("other", None)).folded(true));
        vec![top, Section::new("end", (), Line::of("End", None))]
    }

    #[test]
    fn sections_render_with_their_lines_and_faces() {
        let r = render(&tree(), &HashMap::new());
        assert_eq!(r.text, "Top\nfile\n+a\n-b\nother\nEnd");
        assert_eq!(r.faces, [(0, 3, face::HEADING), (9, 11, face::ADDED)]);
        assert_eq!(r.lines, [0, 1, 1, 1, 2, 3]);
        assert!(r.is_heading(1) && !r.is_heading(2));
        // `other` has nothing to fold, so it is not shown folded.
        assert!(!r.nodes[2].folded);
        assert_eq!(r.nodes[0].end, 5);
    }

    #[test]
    fn a_folded_section_shows_its_heading() {
        let mut folds = HashMap::new();
        folds.insert("f".to_owned(), true);
        let r = render(&tree(), &folds);
        assert_eq!(r.text, "Top\nfile…\nother\nEnd");
        folds.insert("top".to_owned(), true);
        let r = render(&tree(), &folds);
        assert_eq!(r.text, "Top…\nEnd");
        assert_eq!(r.line_of_key("end"), Some(1));
        assert_eq!(r.line_of_key("f"), None);
    }

    // spec: packages/model#R50
    #[test]
    fn a_section_buffer_finds_point_again_and_the_things_around_it() {
        let mut sb = SectionBuffer {
            sections: tree(),
            ..SectionBuffer::default()
        };
        sb.rendered = sb.render();
        // Point on `-b`, the third line of `f`.
        let anchor = sb.rendered.anchor(3).unwrap();
        assert_eq!(
            anchor,
            Anchor {
                key: "f".to_owned(),
                offset: 2
            }
        );
        // A refresh that drops a body line keeps point in its section, at its last line.
        sb.sections[0].children[0].body.pop();
        let r = sb.render();
        assert_eq!(r.line_of_anchor(&anchor), Some(2));
        assert_eq!(sb.rendered.things_at(3).len(), 2);
    }

    // spec: packages/model#R51
    #[test]
    fn section_motions_skip_what_is_not_a_stop_and_stay_among_siblings() {
        let mut sections = tree();
        sections[0].children[1].skip = true;
        let r = render(&sections, &HashMap::new());
        assert_eq!(r.next_heading(0, true).map(|n| n.line), Some(1));
        // `other` (line 4) is skipped.
        assert_eq!(r.next_heading(1, true).map(|n| n.line), Some(5));
        assert_eq!(r.next_heading(5, false).map(|n| n.line), Some(1));
        assert_eq!(r.sibling(0, true).map(|n| n.key.as_str()), Some("end"));
        assert_eq!(r.sibling(1, true).map(|n| n.key.as_str()), None);
    }

    // spec: packages/model#R52
    #[test]
    fn folding_on_a_body_line_folds_its_section_and_cycling_opens_or_folds_all() {
        let mut sb = SectionBuffer {
            sections: tree(),
            ..SectionBuffer::default()
        };
        sb.rendered = sb.render();
        // On `+a`: `f` folds, point to its heading.
        assert_eq!(sb.fold(2, None), Some((1, 0)));
        sb.rendered = sb.render();
        assert_eq!(sb.rendered.text, "Top\nfile…\nother\nEnd");
        // Something is folded: cycling opens everything.
        sb.cycle_global();
        sb.rendered = sb.render();
        assert_eq!(sb.rendered.text, "Top\nfile\n+a\n-b\nother\nEnd");
        // Nothing is: cycling folds all but the top.
        sb.cycle_global();
        sb.rendered = sb.render();
        assert_eq!(sb.rendered.text, "Top\nfile…\nother\nEnd");
        // The children of `top` opened.
        assert!(sb.fold_children(0, false));
        sb.rendered = sb.render();
        assert_eq!(sb.rendered.text, "Top\nfile\n+a\n-b\nother\nEnd");
    }
}
