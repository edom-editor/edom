//! Which-key in the front end: the pause, the panel and its pages.
//!
//! The core answers what can be typed next (`Editor::which_key`) and says after each key
//! whether a panel is wanted and when (`Editor::which_key_status`). Three things are left
//! to a front end (docs/design/decisions/which-key.md, WK-0008), and they are here:
//!
//! - **The pause.** [`WhichKeyTimer`] follows the status. It has no clock: whoever feeds
//!   it keys says what time it is, and it says at what instant it wants to be called back
//!   ([`WhichKeyTimer::deadline`]). The engine passes that on to its host
//!   ([`crate::Engine::next_deadline`], [`crate::Engine::tick`]).
//! - **The panel.** [`Panel`] is the `whichkey` element of the window's document, above
//!   the minibuffer: a heading with the keys typed so far, and the entries in columns.
//!   How many rows and columns there are is decided here from how much fits ([`plan`]),
//!   as for a prompt's candidates; how it looks is in `ui.css`.
//! - **Pages.** When the entries do not fit, the panel shows a page of them, and after
//!   `C-h` the keys `n` and `p` turn the page ([`WhichKeyTimer::paging`]).
//!
//! While the panel is hidden none of this does anything in a frame.

use std::time::{Duration, Instant};

use edom_core::{NodeId, Tree, WhichKey, WhichKeyStatus, WhichKeyTrigger};

use crate::chrome::{element, span, Span};

/// Cells between two columns of entries.
const COLUMN_GAP: usize = 3;
/// Cells between a key and its description.
const KEY_GAP: usize = 1;
/// A description longer than this many characters is cut short
/// (`which-key-max-description-length`).
const MAX_DESCRIPTION: usize = 27;
/// At most this many rows of entries, whatever the size of the window.
pub(crate) const MAX_ROWS: usize = 10;

/// What the timer wants done after it was shown the status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimerAction {
    /// Nothing changes on screen.
    Keep,
    /// Take the panel away.
    Hide,
    /// Ask the core for the keys and show them.
    Show,
}

/// The pause before the panel, as a state machine over the core's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct WhichKeyTimer {
    /// The generation last seen.
    generation: Option<u64>,
    /// When to show the panel, if the generation is still the same then.
    deadline: Option<Instant>,
    /// Whether the panel is showing.
    visible: bool,
    /// Whether the panel was asked for (`C-h` after a prefix), which makes `n` and `p`
    /// turn its pages.
    paging: bool,
}

impl WhichKeyTimer {
    /// The instant at which [`WhichKeyTimer::fire`] should be called.
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Whether `n` and `p` turn the pages of the panel rather than going to the editor.
    pub fn paging(&self) -> bool {
        self.visible && self.paging
    }

    /// The panel could not be shown after all (the core had nothing to list).
    pub fn hidden(&mut self) {
        self.visible = false;
        self.paging = false;
    }

    /// A key was handled or a command ran at `now`, and `status` is what the core says
    /// afterwards.
    pub fn observe(&mut self, status: WhichKeyStatus, now: Instant) -> TimerAction {
        if self.generation == Some(status.generation) {
            return TimerAction::Keep;
        }
        self.generation = Some(status.generation);
        self.deadline = None;
        let was_visible = std::mem::take(&mut self.visible);
        self.paging = false;
        match status.trigger {
            WhichKeyTrigger::Never if was_visible => TimerAction::Hide,
            WhichKeyTrigger::Never => TimerAction::Keep,
            // A panel that is up follows the keys at once: it would otherwise go away and
            // come back a moment later, moving the windows above it twice.
            WhichKeyTrigger::AfterMs(_) if was_visible => {
                self.visible = true;
                TimerAction::Show
            }
            WhichKeyTrigger::AfterMs(ms) => {
                self.deadline = Some(now + Duration::from_millis(u64::from(ms)));
                TimerAction::Keep
            }
            WhichKeyTrigger::Now => {
                self.visible = true;
                self.paging = true;
                TimerAction::Show
            }
        }
    }

    /// It is `now`. Whether the pause is over and the panel should be shown: the deadline
    /// has passed and the sequence is still the one the pause began with.
    pub fn fire(&mut self, status: WhichKeyStatus, now: Instant) -> TimerAction {
        if self.generation != Some(status.generation) {
            // Something changed the sequence without a key (a host changed the settings).
            return self.observe(status, now);
        }
        match self.deadline {
            Some(deadline) if now >= deadline => {
                self.deadline = None;
                self.visible = true;
                TimerAction::Show
            }
            _ => TimerAction::Keep,
        }
    }
}

/// How the entries are divided into rows, columns and pages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Rows of entries on a page.
    pub rows: usize,
    /// The first entry of each page, and after the last page the number of entries.
    pub pages: Vec<usize>,
}

impl Plan {
    pub fn page_count(&self) -> usize {
        self.pages.len().saturating_sub(1).max(1)
    }

    /// The entries of page `page`.
    pub fn page(&self, page: usize) -> std::ops::Range<usize> {
        match (self.pages.get(page), self.pages.get(page + 1)) {
            (Some(start), Some(end)) => *start..*end,
            _ => 0..0,
        }
    }
}

/// The width in cells of a column holding entries with these key and description widths.
fn column_width(widths: &[(usize, usize)]) -> usize {
    let key = widths.iter().map(|w| w.0).max().unwrap_or(0);
    let description = widths.iter().map(|w| w.1).max().unwrap_or(0);
    key + KEY_GAP + description
}

/// Fill columns of `rows` entries from entry `start` while they fit in `cells` cells.
/// Returns the first entry that did not fit. A page has at least one column.
fn pack(widths: &[(usize, usize)], start: usize, rows: usize, cells: usize) -> usize {
    let (mut at, mut used) = (start, 0);
    while at < widths.len() {
        let end = (at + rows).min(widths.len());
        let width = column_width(&widths[at..end]) + if at > start { COLUMN_GAP } else { 0 };
        if at > start && used + width > cells {
            break;
        }
        used += width;
        at = end;
    }
    at
}

/// Divide entries with the given key and description widths (in cells) into columns for a
/// panel `cells` wide and at most `max_rows` high: as few rows as show everything, or else
/// pages of `max_rows` rows.
pub(crate) fn plan(widths: &[(usize, usize)], cells: usize, max_rows: usize) -> Plan {
    let max_rows = max_rows.max(1);
    let total = widths.len();
    for rows in 1..=max_rows {
        if pack(widths, 0, rows, cells) == total {
            return Plan {
                rows,
                pages: vec![0, total],
            };
        }
    }
    let mut pages = vec![0];
    let mut at = 0;
    while at < total {
        at = pack(widths, at, max_rows, cells);
        pages.push(at);
    }
    Plan {
        rows: max_rows,
        pages,
    }
}

/// What the panel shows: the core's answer, as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    pub which: WhichKey,
    /// For each entry: its description as shown, and whether it is a prefix.
    texts: Vec<(String, bool)>,
    /// For each entry: the widths of its key and description in characters.
    widths: Vec<(usize, usize)>,
    /// The page asked for. The panel shows the last page if there are fewer.
    pub page: usize,
    /// Changes whenever anything above does.
    pub serial: u64,
}

impl Shown {
    pub fn new(which: WhichKey, serial: u64) -> Shown {
        let texts: Vec<(String, bool)> = which
            .entries
            .iter()
            .map(|entry| {
                // A key's label may be a guarded package's: drawn without format
                // characters (spec/engine/rendering.md#R85).
                let description = crate::view::clean_chrome(entry.description());
                let description = description.as_ref();
                let mut text = String::new();
                // A prefix is marked with a plus, as which-key marks it, and has its
                // group's name.
                if entry.is_prefix() && !description.starts_with('+') {
                    text.push('+');
                }
                if description.chars().count() > MAX_DESCRIPTION {
                    text.extend(description.chars().take(MAX_DESCRIPTION - 1));
                    text.push('\u{2026}');
                } else {
                    text.push_str(description);
                }
                (text, entry.is_prefix())
            })
            .collect();
        let widths = which
            .entries
            .iter()
            .zip(&texts)
            .map(|(entry, (text, _))| (entry.key_text.chars().count(), text.chars().count()))
            .collect();
        Shown {
            which,
            texts,
            widths,
            page: 0,
            serial,
        }
    }
}

/// The `whichkey` element and what is in it.
pub(crate) struct Panel {
    pub element: NodeId,
    prefix: Span,
    label: Span,
    page: Span,
    columns: NodeId,
    /// What the elements were last built for: the serial of what is shown, the page, the
    /// width in cells and the rows allowed.
    stamp: Option<(u64, usize, usize, usize)>,
    visible: bool,
    /// How far above the frame's bottom the panel is, when it is over the windows.
    over: Option<f32>,
    /// The page shown and how many there are.
    pub at: (usize, usize),
    /// Rows the panel takes, heading included. Zero while hidden.
    pub rows: usize,
}

impl Panel {
    /// Create the element, hidden, as the last child of `parent`.
    pub fn new(tree: &mut Tree, parent: NodeId) -> Panel {
        let panel = element(tree, parent, "whichkey", &[("class", "hidden")]);
        let heading = element(tree, panel, "heading", &[]);
        let prefix = span(tree, heading, "span", "prefix");
        let label = span(tree, heading, "span", "label");
        element(tree, heading, "spacer", &[]);
        let page = span(tree, heading, "span", "page");
        let columns = element(tree, panel, "columns", &[]);
        Panel {
            element: panel,
            prefix,
            label,
            page,
            columns,
            stamp: None,
            visible: false,
            over: None,
            at: (0, 1),
            rows: 0,
        }
    }

    fn set_visible(&mut self, tree: &mut Tree, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            self.set_class(tree);
        }
    }

    fn set_class(&self, tree: &mut Tree) {
        let class = match (self.visible, self.over.is_some()) {
            (false, _) => Some("hidden"),
            (true, true) => Some("over"),
            (true, false) => None,
        };
        tree.set_attr(self.element, "class", class)
            .expect("an element of this tree");
    }

    /// The panel's element, while it is shown over the windows.
    pub fn over_windows(&self) -> Option<NodeId> {
        (self.visible && self.over.is_some()).then_some(self.element)
    }

    /// Put the panel over the windows, its last row `over` pixels above the frame's bottom,
    /// or below them (spec/engine/faces-themes.md#R89).
    pub fn place(&mut self, tree: &mut Tree, over: Option<f32>) {
        if self.over == over {
            return;
        }
        self.over = over;
        let style = over.map(|bottom| format!("bottom: {bottom}px"));
        tree.set_attr(self.element, "style", style.as_deref())
            .expect("an element of this tree");
        self.set_class(tree);
    }

    /// Show `shown` in a panel `cells` cells wide with at most `max_rows` rows of entries,
    /// or hide the panel. When neither what is shown nor the room for it changed, this
    /// does nothing.
    pub fn sync(&mut self, tree: &mut Tree, shown: Option<&Shown>, cells: usize, max_rows: usize) {
        let Some(shown) = shown.filter(|_| max_rows > 0) else {
            if self.visible {
                self.set_visible(tree, false);
                self.stamp = None;
                self.rows = 0;
            }
            return;
        };
        let stamp = (shown.serial, shown.page, cells, max_rows);
        if self.stamp == Some(stamp) {
            return;
        }
        self.stamp = Some(stamp);
        self.set_visible(tree, true);

        let plan = plan(&shown.widths, cells, max_rows);
        let pages = plan.page_count();
        let page = shown.page.min(pages - 1);
        self.at = (page, pages);
        self.rows = plan.rows + 1;

        let which = &shown.which;
        let mut prefix = String::new();
        if which.describing {
            prefix.push_str("describe-key ");
        }
        prefix.push_str(&which.prefix_text);
        tree.set_text(self.prefix.text, &prefix);
        tree.set_text(self.label.text, which.label.as_deref().unwrap_or(""));
        let note = if pages > 1 {
            format!("{}/{pages}  C-h n, C-h p", page + 1)
        } else {
            String::new()
        };
        tree.set_text(self.page.text, &note);

        // The entries of the page, column by column. The elements are made anew: there
        // are a few dozen at most, and only when what is listed changes.
        let old: Vec<NodeId> = tree
            .node(self.columns)
            .map(|columns| columns.children().to_vec())
            .unwrap_or_default();
        for group in old {
            tree.remove(group).expect("a child of the columns");
        }
        let entries = plan.page(page);
        let mut at = entries.start;
        while at < entries.end {
            let end = (at + plan.rows).min(entries.end);
            let group = element(tree, self.columns, "group", &[]);
            let keys = element(tree, group, "column", &[("class", "keys")]);
            let descriptions = element(tree, group, "column", &[("class", "descriptions")]);
            for index in at..end {
                let key = span(tree, keys, "cell", "");
                tree.set_text(key.text, &which.entries[index].key_text);
                let (text, is_prefix) = &shown.texts[index];
                let class = if *is_prefix { "prefix" } else { "" };
                let description = span(tree, descriptions, "cell", class);
                tree.set_text(description.text, text);
            }
            at = end;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(generation: u64, trigger: WhichKeyTrigger) -> WhichKeyStatus {
        WhichKeyStatus {
            generation,
            trigger,
        }
    }

    #[test]
    fn the_pause_runs_from_the_key_and_ends_when_the_sequence_changes() {
        use TimerAction::{Hide, Keep, Show};
        use WhichKeyTrigger::{AfterMs, Never, Now};

        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut timer = WhichKeyTimer::default();
        // No sequence: nothing to wait for.
        assert_eq!(timer.observe(status(0, Never), t0), Keep);
        assert_eq!(timer.deadline(), None);
        // The same generation again (a key outside any sequence) is not looked at.
        assert_eq!(timer.observe(status(0, AfterMs(300)), t0), Keep);
        assert_eq!(timer.deadline(), None);

        // A prefix key: a deadline, and nothing before it.
        assert_eq!(timer.observe(status(1, AfterMs(300)), t0), Keep);
        assert_eq!(timer.deadline(), Some(t0 + ms(300)));
        assert_eq!(timer.fire(status(1, AfterMs(300)), t0 + ms(299)), Keep);
        assert!(!timer.visible());
        assert_eq!(timer.fire(status(1, AfterMs(300)), t0 + ms(300)), Show);
        assert!(timer.visible() && !timer.paging());
        assert_eq!(timer.deadline(), None);
        // It fires once.
        assert_eq!(timer.fire(status(1, AfterMs(300)), t0 + ms(900)), Keep);

        // The next prefix key while the panel is up refills it at once.
        assert_eq!(timer.observe(status(2, AfterMs(300)), t0 + ms(950)), Show);
        assert!(timer.visible());
        assert_eq!(timer.deadline(), None);
        // The sequence ends: the panel goes.
        assert_eq!(timer.observe(status(3, Never), t0 + ms(990)), Hide);
        assert!(!timer.visible());

        // A key before the pause is over cancels it and starts another.
        assert_eq!(timer.observe(status(4, AfterMs(300)), t0 + ms(1000)), Keep);
        assert_eq!(timer.observe(status(5, AfterMs(300)), t0 + ms(1100)), Keep);
        assert_eq!(timer.deadline(), Some(t0 + ms(1400)));
        assert_eq!(timer.fire(status(5, AfterMs(300)), t0 + ms(1300)), Keep);
        // The sequence ended before the deadline: no panel, no deadline.
        assert_eq!(timer.observe(status(6, Never), t0 + ms(1350)), Keep);
        assert_eq!(timer.deadline(), None);
        assert_eq!(timer.fire(status(6, Never), t0 + ms(2000)), Keep);

        // Asked for: at once, and its pages can be turned.
        assert_eq!(timer.observe(status(7, AfterMs(300)), t0 + ms(2100)), Keep);
        assert_eq!(timer.observe(status(8, Now), t0 + ms(2150)), Show);
        assert!(timer.paging());
        assert_eq!(timer.deadline(), None);
        // The core had nothing to list after all.
        timer.hidden();
        assert!(!timer.visible() && !timer.paging());
    }

    #[test]
    fn entries_fill_as_few_rows_as_fit_and_then_pages() {
        // Ten entries, each a key of one cell and a description of six: a column is 8
        // cells wide and columns are 3 apart.
        let widths = vec![(1, 6); 10];
        // Everything in one row needs 10 * 8 + 9 * 3 = 107 cells.
        assert_eq!(plan(&widths, 107, 5).rows, 1);
        assert_eq!(plan(&widths, 106, 5).rows, 2);
        // Two columns of five: 8 + 3 + 8.
        let two = plan(&widths, 19, 5);
        assert_eq!((two.rows, two.page_count()), (5, 1));
        assert_eq!(two.page(0), 0..10);
        // One column fits and five rows are allowed: two pages.
        let paged = plan(&widths, 18, 5);
        assert_eq!((paged.rows, paged.page_count()), (5, 2));
        assert_eq!((paged.page(0), paged.page(1)), (0..5, 5..10));
        assert_eq!(paged.page(2), 0..0);
        // A panel narrower than one column still shows a column a page.
        assert_eq!(plan(&widths, 2, 4).page_count(), 3);
        // Nothing to show.
        let none = plan(&[], 80, 5);
        assert_eq!((none.rows, none.page_count()), (1, 1));
        assert_eq!(none.page(0), 0..0);
        // A column is as wide as its widest key and its widest description.
        let mixed = [(1, 3), (5, 1), (1, 1)];
        assert_eq!(column_width(&mixed), 5 + 1 + 3);
    }
}
