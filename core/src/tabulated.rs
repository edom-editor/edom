//! Tabulated lists: a buffer of rows in columns, as Emacs's `tabulated-list-mode` (S7 of
//! the package model, docs/design/package-model.md §6).
//!
//! A package says what the list is (Emacs's `tabulated-list-format`, `tabulated-list-entries`
//! and `tabulated-list-padding` in one [`TabulatedList`]) and prints it into a buffer
//! (`tabulated-list-print`, [`Editor::tabulated_list_print`]); the editor keeps it with the
//! buffer, writes it as [`crate::section`]s (a group of rows is a foldable section), and
//! answers which entry and which cell point is on (`tabulated-list-get-id`) and sorts by the
//! column at point (`tabulated-list-sort`). Like a dired listing the buffer is read-only and
//! written without a transaction.
//!
//! Each row is the padding (where an entry's tag goes, as `tabulated-list-put-tag` puts
//! one: `D` for a row flagged for deletion), then each column's cell cut to the column's
//! width with an ellipsis (or not, for a column that does not truncate) and padded to it,
//! then the column's `pad_right` spaces; the last column is neither cut nor padded. Every
//! cell is one line (spec/packages/model.md R54 to R57).

use std::cmp::Ordering;
use std::collections::HashMap;

use edom_protocol::{BufferId, WireError};

use crate::editor::Editor;
use crate::section::{Line, Rendered, Section, SectionBuffer};
use crate::text::one_line;

/// How a column sorts.
#[derive(Debug, Clone, Copy)]
pub enum Sort {
    /// It does not: sorting on it is refused.
    No,
    /// By its cells' text.
    Text,
    /// By a comparison of its cells' text.
    By(fn(&str, &str) -> Ordering),
}

/// One column of a list (an element of `tabulated-list-format`).
#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub width: usize,
    pub sort: Sort,
    /// Spaces after the cell (`:pad-right`, 1 unless said).
    pub pad_right: usize,
    /// A cell wider than the column is cut, with `…` (unless the column says not).
    pub truncate: bool,
}

impl Column {
    pub fn new(name: impl Into<String>, width: usize) -> Column {
        Column {
            name: name.into(),
            width,
            sort: Sort::Text,
            pad_right: 1,
            truncate: true,
        }
    }

    pub fn sort(mut self, sort: Sort) -> Column {
        self.sort = sort;
        self
    }

    pub fn pad_right(mut self, spaces: usize) -> Column {
        self.pad_right = spaces;
        self
    }

    /// A cell wider than the column runs past it instead of being cut.
    pub fn no_truncate(mut self) -> Column {
        self.truncate = false;
        self
    }
}

/// A cell: its text, in a face or not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub face: Option<&'static str>,
}

impl Cell {
    pub fn new(text: impl Into<String>, face: Option<&'static str>) -> Cell {
        Cell {
            text: text.into(),
            face,
        }
    }
}

impl From<String> for Cell {
    fn from(text: String) -> Cell {
        Cell { text, face: None }
    }
}

impl From<&str> for Cell {
    fn from(text: &str) -> Cell {
        Cell::from(text.to_owned())
    }
}

/// One row (an element of `tabulated-list-entries`): what it stands for, its cells.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    /// What `tabulated-list-get-id` gives on its row; `None` for a row that stands for
    /// nothing.
    pub id: Option<String>,
    pub cells: Vec<Cell>,
    /// The group it is listed under, a foldable section; rows of one group are kept
    /// together, groups in the order they first come in.
    pub group: Option<String>,
    /// What its padding shows (`tabulated-list-put-tag`).
    pub tag: Option<String>,
}

impl Entry {
    pub fn new(id: impl Into<String>, cells: Vec<Cell>) -> Entry {
        Entry {
            id: Some(id.into()),
            cells,
            ..Entry::default()
        }
    }
}

/// What a line of a printed list is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// A line above the table: a title, help.
    Preamble,
    /// The column names.
    Header,
    /// What shows when there are no rows, or while they are read.
    Placeholder,
    Group(String),
    /// The entry at this index of [`TabulatedList::entries`].
    Entry(usize),
}

/// A list as a package gives it.
#[derive(Debug, Clone, Default)]
pub struct TabulatedList {
    /// `tabulated-list-format`.
    pub format: Vec<Column>,
    /// `tabulated-list-entries`.
    pub entries: Vec<Entry>,
    /// `tabulated-list-padding`: the columns left of the first cell, where tags go.
    pub padding: usize,
    /// Lines above the table.
    pub preamble: Vec<Line>,
    /// A line of the column names, in this face, below the preamble (Emacs draws them in
    /// the header line); `None` for none.
    pub header: Option<Option<&'static str>>,
    /// Shown below the column names: when there are no entries, or always.
    pub placeholder: Option<(Line, bool)>,
    /// The face of the groups' headings.
    pub group_face: Option<&'static str>,
    /// `tabulated-list-sort-key`: the column sorted on and whether reversed. Kept with
    /// the buffer when a list is printed again with none.
    pub sort_key: Option<(usize, bool)>,
    /// The column whose order the rows are in while there is no sort key; else they are
    /// in the order given.
    pub default_sort: Option<usize>,
}

/// `text` cut to `width` characters with `…` at the end, on one line.
fn cut(text: &str, width: usize) -> String {
    let n = text.chars().count();
    if n > width {
        let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
        cut.push('…');
        cut
    } else {
        text.to_owned()
    }
}

fn padded(text: String, width: usize) -> String {
    let n = text.chars().count();
    if n >= width {
        text
    } else {
        text + &" ".repeat(width - n)
    }
}

impl TabulatedList {
    /// The order the entries are shown in: groups together in the order they first come
    /// in, and within them by the sort key's column (or the default column), stable.
    pub fn order(&self) -> Vec<usize> {
        let mut groups: Vec<&Option<String>> = Vec::new();
        for entry in &self.entries {
            if !groups.contains(&&entry.group) {
                groups.push(&entry.group);
            }
        }
        let group = |e: &Entry| groups.iter().position(|g| **g == e.group).unwrap_or(0);
        let by = self
            .sort_key
            .or(self.default_sort.map(|c| (c, false)))
            .and_then(|(c, rev)| Some((c, rev, self.format.get(c)?.sort)));
        let mut order: Vec<usize> = (0..self.entries.len()).collect();
        order.sort_by(|&a, &b| {
            let (a, b) = (&self.entries[a], &self.entries[b]);
            group(a).cmp(&group(b)).then_with(|| {
                let Some((c, rev, sort)) = by else {
                    return Ordering::Equal;
                };
                fn text(e: &Entry, c: usize) -> &str {
                    e.cells.get(c).map_or("", |cell| cell.text.as_str())
                }
                let o = match sort {
                    Sort::No => Ordering::Equal,
                    Sort::Text => text(a, c).cmp(text(b, c)),
                    Sort::By(f) => f(text(a, c), text(b, c)),
                };
                if rev {
                    o.reverse()
                } else {
                    o
                }
            })
        });
        order
    }

    /// Where each column starts and ends on a row, in characters; the last runs on.
    pub fn spans(&self) -> Vec<(usize, usize)> {
        let mut at = self.padding;
        let n = self.format.len();
        self.format
            .iter()
            .enumerate()
            .map(|(i, column)| {
                let start = at;
                at += column.width + column.pad_right;
                (start, if i + 1 == n { usize::MAX } else { at })
            })
            .collect()
    }

    /// The column at character `column` of a row: the first one left of the table.
    pub fn column_at(&self, column: usize) -> Option<usize> {
        let spans = self.spans();
        spans
            .iter()
            .position(|(start, end)| column >= *start && column < *end)
            .or_else(|| (column < spans.first()?.0).then_some(0))
    }

    /// A row's line: the padding (with its tag), then each cell.
    fn row(&self, entry: &Entry) -> Line {
        let mut line = Line::new();
        if self.padding > 0 {
            let tag = entry.tag.as_deref().map(one_line).unwrap_or_default();
            line.push(padded(cut(&tag, self.padding), self.padding), None);
        }
        let n = self.format.len().min(entry.cells.len());
        for (i, (cell, column)) in entry.cells.iter().zip(&self.format).enumerate() {
            let text = one_line(&cell.text);
            if i + 1 == n {
                line.push(text, cell.face);
                break;
            }
            let text = if column.truncate {
                cut(&text, column.width)
            } else {
                text
            };
            line.push(padded(text, column.width), cell.face);
            line.push(" ".repeat(column.pad_right), None);
        }
        line
    }

    fn header_line(&self, face: Option<&'static str>) -> Line {
        let mut line = Line::new();
        line.push(" ".repeat(self.padding), None);
        let n = self.format.len();
        for (i, column) in self.format.iter().enumerate() {
            if i + 1 == n {
                line.push(column.name.clone(), face);
            } else {
                let name = padded(cut(&one_line(&column.name), column.width), column.width)
                    + &" ".repeat(column.pad_right);
                line.push(name, face);
            }
        }
        line
    }

    /// The list as sections: the preamble, the column names, the placeholder, the rows
    /// (in groups when they have them).
    pub fn sections(&self) -> Vec<Section<Row>> {
        let mut sections: Vec<Section<Row>> = Vec::new();
        let fixed = |key: String, row: Row, line: Line| {
            let mut section = Section::new(key, row, line);
            section.skip = true;
            section
        };
        for (i, line) in self.preamble.iter().enumerate() {
            sections.push(fixed(format!("preamble:{i}"), Row::Preamble, line.clone()));
        }
        if let Some(face) = self.header {
            sections.push(fixed(
                "header".to_owned(),
                Row::Header,
                self.header_line(face),
            ));
        }
        if let Some((line, always)) = &self.placeholder {
            if *always || self.entries.is_empty() {
                sections.push(fixed(
                    "placeholder".to_owned(),
                    Row::Placeholder,
                    line.clone(),
                ));
            }
        }
        let mut groups: Vec<Section<Row>> = Vec::new();
        for index in self.order() {
            let entry = &self.entries[index];
            let row = Section::new(format!("row:{index}"), Row::Entry(index), self.row(entry));
            match &entry.group {
                Some(group) => {
                    let key = format!("group:{group}");
                    if groups.last().is_none_or(|g| g.key != key) {
                        groups.push(Section::new(
                            key,
                            Row::Group(group.clone()),
                            Line::of(one_line(group), self.group_face),
                        ));
                    }
                    groups.last_mut().expect("just pushed").children.push(row);
                }
                None => sections.push(row),
            }
        }
        sections.extend(groups);
        sections
    }
}

/// A list printed into a buffer, as the editor keeps it.
#[derive(Debug, Clone, Default)]
pub struct Printed {
    pub list: TabulatedList,
    pub sections: SectionBuffer<Row>,
}

/// Where point goes when a list is printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintPoint {
    /// On the first row (a group's heading, or an entry), at the first cell.
    First,
    /// On the same line and column, within the text.
    Line,
    /// On the row of the same entry if it is still listed (`tabulated-list-print`'s
    /// REMEMBER-POS), else on the same line.
    Entry,
    /// On this line, at this column.
    At(usize, usize),
}

impl Editor {
    /// Print `list` into `buffer` (`tabulated-list-print`): write it, keep it with the
    /// buffer, and put point as `point` says. A list with no sort key keeps the one the
    /// buffer's list had; its folds are kept.
    pub fn tabulated_list_print(
        &mut self,
        buffer: BufferId,
        mut list: TabulatedList,
        point: PrintPoint,
    ) -> Result<(), WireError> {
        let old = self.tabulated.remove(&buffer);
        if list.sort_key.is_none() {
            list.sort_key = old.as_ref().and_then(|p| p.list.sort_key);
        }
        let folds: HashMap<String, bool> = old.map(|p| p.sections.folds).unwrap_or_default();
        let id_at_point = (point == PrintPoint::Entry)
            .then(|| self.tabulated_list_get_id(buffer))
            .flatten();
        let mut printed = Printed {
            sections: SectionBuffer {
                sections: list.sections(),
                folds,
                rendered: Rendered::default(),
            },
            list,
        };
        printed.sections.rendered = printed.sections.render();
        let rendered = &printed.sections.rendered;
        let first = rendered
            .nodes
            .iter()
            .find(|n| matches!(n.thing, Row::Entry(_) | Row::Group(_)))
            .map(|n| n.line);
        let entry_line = id_at_point.and_then(|id| {
            rendered.nodes.iter().find_map(|n| match n.thing {
                Row::Entry(i) if printed.list.entries[i].id.as_deref() == Some(&id) => Some(n.line),
                _ => None,
            })
        });
        let first_column = printed.list.spans().first().map_or(0, |s| s.0);
        let leaf = self.buf(buffer)?;
        let line = leaf.line_of(leaf.point());
        let column = leaf.point() - leaf.line_start(line);
        let (line, column) = match point {
            PrintPoint::First => (first.unwrap_or(0), first_column),
            PrintPoint::Line => (line, column),
            PrintPoint::Entry => (entry_line.unwrap_or(line), column),
            PrintPoint::At(line, column) => (line, column),
        };
        let leaf = self
            .buffer_raw_mut(buffer)
            .ok_or_else(|| crate::editor::unknown_buffer(buffer))?;
        let before = leaf.rope().clone();
        rendered.draw(leaf, line, column);
        let changed = *leaf.rope() != before;
        self.note_buffer_text(buffer);
        if changed {
            self.forget_buffer_undo(buffer);
        }
        // Lists of buffers that are gone go with them.
        let gone: Vec<BufferId> = self
            .tabulated
            .keys()
            .copied()
            .filter(|b| self.buffer(*b).is_none())
            .collect();
        for b in gone {
            self.tabulated.remove(&b);
        }
        self.tabulated.insert(buffer, printed);
        Ok(())
    }

    /// The list printed in `buffer`, if one is.
    pub fn tabulated_list(&self, buffer: BufferId) -> Option<&TabulatedList> {
        self.tabulated.get(&buffer).map(|p| &p.list)
    }

    /// What line `line` of `buffer`'s list is.
    pub fn tabulated_list_row(&self, buffer: BufferId, line: usize) -> Option<Row> {
        let printed = self.tabulated.get(&buffer)?;
        let rendered = &printed.sections.rendered;
        let node = &rendered.nodes[rendered.node_at(line)?];
        (node.line == line).then(|| node.thing.clone())
    }

    /// The entry of the row point is on, in `buffer`'s list.
    pub fn tabulated_list_entry(&self, buffer: BufferId) -> Option<&Entry> {
        let leaf = self.buffer(buffer)?;
        match self.tabulated_list_row(buffer, leaf.line_of(leaf.point()))? {
            Row::Entry(i) => self.tabulated.get(&buffer)?.list.entries.get(i),
            _ => None,
        }
    }

    /// `tabulated-list-get-id`: the id of the entry of the row point is on.
    pub fn tabulated_list_get_id(&self, buffer: BufferId) -> Option<String> {
        self.tabulated_list_entry(buffer)?.id.clone()
    }

    /// The column point is in, by its index, and the text of the entry's cell there.
    pub fn tabulated_list_cell(&self, buffer: BufferId) -> Option<(usize, String)> {
        let leaf = self.buffer(buffer)?;
        let line = leaf.line_of(leaf.point());
        let column = leaf.point() - leaf.line_start(line);
        let entry = self.tabulated_list_entry(buffer)?;
        let i = self.tabulated.get(&buffer)?.list.column_at(column)?;
        Some((i, entry.cells.get(i)?.text.trim().to_owned()))
    }

    /// `tabulated-list-sort`: sort `buffer`'s list by the column point is in, or the
    /// other way when it is sorted by it already; point stays on its line. The column's
    /// name and whether the order is reversed.
    pub fn tabulated_list_sort(&mut self, buffer: BufferId) -> Result<(String, bool), WireError> {
        let leaf = self.buf(buffer)?;
        let line = leaf.line_of(leaf.point());
        let column = leaf.point() - leaf.line_start(line);
        let printed = self
            .tabulated
            .get(&buffer)
            .ok_or_else(|| WireError::new(NOT_TABULATED, "Not a tabulated list"))?;
        let list = &printed.list;
        let c = list
            .column_at(column)
            .ok_or_else(|| WireError::new(NOT_TABULATED, "No column here"))?;
        if matches!(list.format[c].sort, Sort::No) {
            return Err(WireError::new(
                NOT_TABULATED,
                format!("Cannot sort by {}", list.format[c].name),
            ));
        }
        let reversed = matches!(list.sort_key, Some((k, rev)) if k == c && !rev);
        let name = list.format[c].name.clone();
        let mut list = list.clone();
        list.sort_key = Some((c, reversed));
        self.tabulated_list_print(buffer, list, PrintPoint::Line)?;
        Ok((name, reversed))
    }

    /// Fold the group point is in, or show it again.
    pub fn tabulated_list_fold(&mut self, buffer: BufferId) -> Result<(), WireError> {
        let leaf = self.buf(buffer)?;
        let line = leaf.line_of(leaf.point());
        let Some(printed) = self.tabulated.get_mut(&buffer) else {
            return Err(WireError::new(NOT_TABULATED, "Not a tabulated list"));
        };
        let Some((line, column)) = printed.sections.fold(line, None) else {
            return Ok(());
        };
        let list = printed.list.clone();
        self.tabulated_list_print(buffer, list, PrintPoint::At(line, column))
    }
}

/// Error kind of a tabulated-list command where there is no list or no column.
pub const NOT_TABULATED: &str = "not-tabulated";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::section;

    fn list() -> TabulatedList {
        TabulatedList {
            format: vec![Column::new("Name", 5), Column::new("Size", 4)],
            entries: vec![
                Entry::new("b", vec!["bravo-long".into(), "2".into()]),
                Entry::new("a", vec!["alpha".into(), "10".into()]),
            ],
            padding: 2,
            header: Some(None),
            ..TabulatedList::default()
        }
    }

    // spec: packages/model#R54
    #[test]
    fn rows_are_cut_padded_and_one_line_each() {
        let mut l = list();
        l.entries[1].tag = Some("D".to_owned());
        l.entries[1].cells[1].text = "1\n0".to_owned();
        let r = section::render(&l.sections(), &HashMap::new());
        assert_eq!(r.text, "  Name  Size\n  brav… 2\nD alpha 1 0");
        assert_eq!(l.column_at(0), Some(0));
        assert_eq!(l.column_at(8), Some(1));
        assert_eq!(l.column_at(40), Some(1));
    }

    // spec: packages/model#R55
    #[test]
    fn sorting_keeps_groups_together_in_their_first_order() {
        let mut l = list();
        l.header = None;
        l.entries
            .push(Entry::new("c", vec!["charlie".into(), "3".into()]));
        l.entries[0].group = Some("x".to_owned());
        l.entries[2].group = Some("x".to_owned());
        l.entries[1].group = Some("y".to_owned());
        l.sort_key = Some((0, true));
        assert_eq!(l.order(), [2, 0, 1]);
        l.sort_key = Some((0, false));
        let r = section::render(&l.sections(), &HashMap::new());
        assert_eq!(r.text, "x\n  brav… 2\n  char… 3\ny\n  alpha 10");
    }
}
