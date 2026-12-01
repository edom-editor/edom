//! Text properties, stored as ranges.
//!
//! For each property name the store keeps a sorted list of disjoint, non-empty spans. Adjacent
//! spans with equal values are always merged, so the representation is a canonical function of
//! "which value does each character carry". Two stores are equal exactly when every character
//! has the same properties in both.

use std::collections::BTreeMap;

use edom_protocol::Value;

/// One run of characters `[start, end)` carrying `value` for some property name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropSpan {
    pub start: usize,
    pub end: usize,
    pub value: Value,
}

/// A span together with its property name: what a deletion removed, kept so undo can put it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropFragment {
    pub name: String,
    pub span: PropSpan,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Props {
    by_name: BTreeMap<String, Vec<PropSpan>>,
}

/// Remove coverage of `[start, end)` from `spans` without shifting anything. Returns the removed
/// pieces, clipped to the range.
fn cut(spans: &mut Vec<PropSpan>, start: usize, end: usize) -> Vec<PropSpan> {
    let mut removed = Vec::new();
    if start >= end {
        return removed;
    }
    let mut i = spans.partition_point(|s| s.end <= start);
    while i < spans.len() && spans[i].start < end {
        let span = &mut spans[i];
        removed.push(PropSpan {
            start: span.start.max(start),
            end: span.end.min(end),
            value: span.value.clone(),
        });
        if span.start < start && span.end > end {
            let right = PropSpan {
                start: end,
                end: span.end,
                value: span.value.clone(),
            };
            span.end = start;
            spans.insert(i + 1, right);
            break;
        } else if span.start < start {
            span.end = start;
            i += 1;
        } else if span.end > end {
            span.start = end;
            break;
        } else {
            spans.remove(i);
        }
    }
    removed
}

/// Merge `spans[i - 1]` and `spans[i]` if they touch and carry the same value.
fn merge_seam(spans: &mut Vec<PropSpan>, i: usize) -> bool {
    if i == 0 || i >= spans.len() {
        return false;
    }
    if spans[i - 1].end == spans[i].start && spans[i - 1].value == spans[i].value {
        spans[i - 1].end = spans[i].end;
        spans.remove(i);
        return true;
    }
    false
}

/// Insert `span` into a gap (nothing in `spans` may overlap it) and merge with its neighbours.
fn put(spans: &mut Vec<PropSpan>, span: PropSpan) {
    if span.start >= span.end || span.value.is_nil() {
        return;
    }
    let i = spans.partition_point(|s| s.end <= span.start);
    spans.insert(i, span);
    merge_seam(spans, i + 1);
    merge_seam(spans, i);
}

/// The most distinct text property names a buffer carries (spec/core/text.md#R69): every
/// insertion visits each name, so this bounds what a keystroke costs.
pub const PROP_NAMES_MAX: usize = 1024;

impl Props {
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.by_name.keys().map(String::as_str)
    }

    /// Whether setting `name` (to a value that is not nil) would add a name past
    /// [`PROP_NAMES_MAX`].
    pub(crate) fn would_pass_names_max(&self, name: &str) -> bool {
        self.by_name.len() >= PROP_NAMES_MAX && !self.by_name.contains_key(name)
    }

    pub(crate) fn spans(&self, name: &str) -> &[PropSpan] {
        self.by_name.get(name).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&str, &PropSpan)> {
        self.by_name
            .iter()
            .flat_map(|(name, spans)| spans.iter().map(move |s| (name.as_str(), s)))
    }

    pub(crate) fn get(&self, pos: usize, name: &str) -> Option<&Value> {
        let spans = self.by_name.get(name)?;
        let i = spans.partition_point(|s| s.end <= pos);
        spans.get(i).filter(|s| s.start <= pos).map(|s| &s.value)
    }

    /// Every property of the character at `pos`, in name order.
    pub(crate) fn at(&self, pos: usize) -> impl Iterator<Item = (&str, &Value)> {
        self.by_name
            .keys()
            .filter_map(move |name| self.get(pos, name).map(|value| (name.as_str(), value)))
    }

    /// Account for `n` characters inserted at `pos`. Spans to the right shift. A span that
    /// strictly contains `pos` grows to cover the new text when `grow` is set and is split
    /// around it otherwise. Text inserted at a span's edge never joins the span.
    pub(crate) fn insert_gap(&mut self, pos: usize, n: usize, grow: bool) {
        if n == 0 {
            return;
        }
        for spans in self.by_name.values_mut() {
            let mut i = spans.partition_point(|s| s.end <= pos);
            if i < spans.len() && spans[i].start < pos {
                if grow {
                    spans[i].end += n;
                } else {
                    let right = PropSpan {
                        start: pos + n,
                        end: spans[i].end + n,
                        value: spans[i].value.clone(),
                    };
                    spans[i].end = pos;
                    spans.insert(i + 1, right);
                    i += 1;
                }
                i += 1;
            }
            for span in &mut spans[i..] {
                span.start += n;
                span.end += n;
            }
        }
    }

    /// Account for the deletion of `[start, end)`. Spans inside it disappear, spans crossing its
    /// edges are clipped, spans to the right shift left. The removed pieces are appended to
    /// `removed` (with their positions before the deletion) when it is given.
    pub(crate) fn remove_range(
        &mut self,
        start: usize,
        end: usize,
        mut removed: Option<&mut Vec<PropFragment>>,
    ) {
        if start >= end {
            return;
        }
        let n = end - start;
        let mut emptied = false;
        for (name, spans) in &mut self.by_name {
            let pieces = cut(spans, start, end);
            if let Some(out) = removed.as_deref_mut() {
                out.extend(pieces.into_iter().map(|span| PropFragment {
                    name: name.clone(),
                    span,
                }));
            }
            let i = spans.partition_point(|s| s.end <= start);
            for span in &mut spans[i..] {
                span.start -= n;
                span.end -= n;
            }
            merge_seam(spans, i);
            emptied |= spans.is_empty();
        }
        if emptied {
            self.by_name.retain(|_, spans| !spans.is_empty());
        }
    }

    /// Set `name` to `value` on `[start, end)`; a nil value removes the property there. Returns
    /// what the range carried before, clipped to the range.
    pub(crate) fn set(
        &mut self,
        start: usize,
        end: usize,
        name: &str,
        value: &Value,
    ) -> Vec<PropSpan> {
        if start >= end {
            return Vec::new();
        }
        if value.is_nil() {
            let Some(spans) = self.by_name.get_mut(name) else {
                return Vec::new();
            };
            let old = cut(spans, start, end);
            if spans.is_empty() {
                self.by_name.remove(name);
            }
            return old;
        }
        if !self.by_name.contains_key(name) {
            self.by_name.insert(name.to_owned(), Vec::new());
        }
        let spans = self.by_name.get_mut(name).expect("just ensured");
        let old = cut(spans, start, end);
        put(
            spans,
            PropSpan {
                start,
                end,
                value: value.clone(),
            },
        );
        old
    }

    /// Undo a [`Props::set`] on `[start, end)`: put back exactly `old`.
    pub(crate) fn restore(&mut self, start: usize, end: usize, name: &str, old: &[PropSpan]) {
        self.set(start, end, name, &Value::nil());
        for span in old {
            self.put(name, span.clone());
        }
    }

    /// Put a span back into a range that currently carries nothing for `name`.
    pub(crate) fn put(&mut self, name: &str, span: PropSpan) {
        if span.start >= span.end || span.value.is_nil() {
            return;
        }
        if !self.by_name.contains_key(name) {
            self.by_name.insert(name.to_owned(), Vec::new());
        }
        put(self.by_name.get_mut(name).expect("just ensured"), span);
    }

    /// Check the representation invariants against a text of `len` characters.
    pub(crate) fn check(&self, len: usize) -> Result<(), String> {
        for (name, spans) in &self.by_name {
            if spans.is_empty() {
                return Err(format!("property {name:?} has an empty span list"));
            }
            for (i, span) in spans.iter().enumerate() {
                if span.start >= span.end {
                    return Err(format!("{name:?}: empty span {span:?}"));
                }
                if span.end > len {
                    return Err(format!("{name:?}: span {span:?} exceeds length {len}"));
                }
                if span.value.is_nil() {
                    return Err(format!("{name:?}: span {span:?} carries nil"));
                }
                if let Some(next) = spans.get(i + 1) {
                    if next.start < span.end {
                        return Err(format!("{name:?}: {span:?} overlaps {next:?}"));
                    }
                    if next.start == span.end && next.value == span.value {
                        return Err(format!("{name:?}: {span:?} and {next:?} are not merged"));
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(n: i64) -> Value {
        Value::Int(n)
    }

    fn spans(props: &Props, name: &str) -> Vec<(usize, usize, i64)> {
        props
            .spans(name)
            .iter()
            .map(|s| match s.value {
                Value::Int(n) => (s.start, s.end, n),
                _ => panic!("test values are integers"),
            })
            .collect()
    }

    // spec: core/text#R17
    #[test]
    fn set_overwrites_splits_and_merges() {
        let mut p = Props::default();
        assert!(p.set(2, 8, "face", &v(1)).is_empty());
        assert_eq!(spans(&p, "face"), [(2, 8, 1)]);

        // Overwriting the middle splits the old span and reports what was there.
        let old = p.set(4, 6, "face", &v(2));
        assert_eq!(
            old,
            [PropSpan {
                start: 4,
                end: 6,
                value: v(1)
            }]
        );
        assert_eq!(spans(&p, "face"), [(2, 4, 1), (4, 6, 2), (6, 8, 1)]);

        // Setting the old value again merges everything back.
        p.set(4, 6, "face", &v(1));
        assert_eq!(spans(&p, "face"), [(2, 8, 1)]);

        // A range touching an equal span extends it.
        p.set(8, 10, "face", &v(1));
        p.set(0, 2, "face", &v(1));
        assert_eq!(spans(&p, "face"), [(0, 10, 1)]);
        p.check(10).unwrap();
    }

    // spec: core/text#R17
    #[test]
    fn nil_removes_and_empty_names_disappear() {
        let mut p = Props::default();
        p.set(0, 4, "face", &v(1));
        let old = p.set(1, 3, "face", &Value::nil());
        assert_eq!(old.len(), 1);
        assert_eq!(spans(&p, "face"), [(0, 1, 1), (3, 4, 1)]);
        p.set(0, 9, "face", &Value::nil());
        assert_eq!(p.names().count(), 0);
        assert!(p.set(0, 9, "other", &Value::nil()).is_empty());
        assert_eq!(p, Props::default());
    }

    #[test]
    fn empty_ranges_are_ignored() {
        let mut p = Props::default();
        p.set(3, 3, "face", &v(1));
        assert_eq!(p, Props::default());
    }

    // spec: core/text#R18
    #[test]
    fn insertion_shifts_grows_or_splits() {
        let mut p = Props::default();
        p.set(2, 6, "face", &v(1));

        // Before the span, and at its start: the span shifts.
        p.insert_gap(0, 1, true);
        assert_eq!(spans(&p, "face"), [(3, 7, 1)]);
        p.insert_gap(3, 2, true);
        assert_eq!(spans(&p, "face"), [(5, 9, 1)]);

        // At its end: nothing happens.
        p.insert_gap(9, 3, true);
        assert_eq!(spans(&p, "face"), [(5, 9, 1)]);

        // Strictly inside: grow or split.
        p.insert_gap(6, 2, true);
        assert_eq!(spans(&p, "face"), [(5, 11, 1)]);
        p.insert_gap(6, 2, false);
        assert_eq!(spans(&p, "face"), [(5, 6, 1), (8, 13, 1)]);
        p.check(13).unwrap();
    }

    // spec: core/text#R19
    #[test]
    fn deletion_clips_shifts_and_merges() {
        let mut p = Props::default();
        p.set(0, 2, "face", &v(1));
        p.set(4, 6, "face", &v(1));
        p.set(6, 9, "face", &v(2));
        p.set(3, 5, "link", &v(7));

        let mut removed = Vec::new();
        p.remove_range(2, 4, Some(&mut removed));
        // The two equal spans now touch and merge.
        assert_eq!(spans(&p, "face"), [(0, 4, 1), (4, 7, 2)]);
        assert_eq!(spans(&p, "link"), [(2, 3, 7)]);
        assert_eq!(
            removed,
            [PropFragment {
                name: "link".into(),
                span: PropSpan {
                    start: 3,
                    end: 4,
                    value: v(7)
                }
            }]
        );

        // A deletion crossing span edges clips both sides.
        p.remove_range(3, 5, None);
        assert_eq!(spans(&p, "face"), [(0, 3, 1), (3, 5, 2)]);
        // Deleting everything a name covers drops the name.
        p.remove_range(2, 3, None);
        assert_eq!(p.names().collect::<Vec<_>>(), ["face"]);
        p.check(4).unwrap();
    }

    // spec: core/text#R18
    #[test]
    fn deletion_then_split_insert_and_put_is_the_identity() {
        let mut p = Props::default();
        p.set(0, 2, "face", &v(1));
        p.set(4, 6, "face", &v(1));
        p.set(1, 5, "link", &v(7));
        let before = p.clone();

        let mut removed = Vec::new();
        p.remove_range(1, 5, Some(&mut removed));
        assert_eq!(spans(&p, "face"), [(0, 2, 1)]);
        p.insert_gap(1, 4, false);
        for fragment in removed {
            p.put(&fragment.name, fragment.span);
        }
        assert_eq!(p, before);
    }

    // spec: core/text#R17
    #[test]
    fn lookup_by_position() {
        let mut p = Props::default();
        p.set(2, 4, "face", &v(1));
        p.set(3, 6, "link", &v(2));
        assert_eq!(p.get(1, "face"), None);
        assert_eq!(p.get(2, "face"), Some(&v(1)));
        assert_eq!(p.get(4, "face"), None);
        assert_eq!(
            p.at(3).collect::<Vec<_>>(),
            [("face", &v(1)), ("link", &v(2))]
        );
        assert_eq!(p.iter().count(), 2);
    }

    // spec: core/text#R19
    #[test]
    fn restore_undoes_set() {
        let mut p = Props::default();
        p.set(0, 3, "face", &v(1));
        p.set(5, 8, "face", &v(2));
        let before = p.clone();
        let old = p.set(2, 6, "face", &v(3));
        p.restore(2, 6, "face", &old);
        assert_eq!(p, before);
        let old = p.set(2, 6, "face", &Value::nil());
        p.restore(2, 6, "face", &old);
        assert_eq!(p, before);
    }
}
