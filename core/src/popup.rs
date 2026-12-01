//! A popup of candidates at point: what company-box draws for completion, and what an input
//! method's candidates will be drawn as.
//!
//! The core only says what is to be shown; the engine draws it over the text, anchored at a
//! place in a buffer, below the line or above it when there is no room below, without moving
//! anything else (`docs/design/decisions/lsp.md`, LSP-0008). Each feature that shows a popup owns
//! one under a name of its own (`"completion"`, `"input-method"`); the one set last is shown, and
//! clearing it shows the one before, if it is still set.
//!
//! ```ignore
//! editor.set_popup("input-method", Some(Popup::new(buffer, start, rows).with_selected(Some(0))));
//! editor.select_popup_row("input-method", Some(1));   // cheap: rows are kept
//! editor.set_popup("input-method", None);             // gone
//! ```
//!
//! The popup is drawn only in a window that shows its buffer, and only while that buffer
//! is current. It is not part of the tree or the undo log. Keys are not the popup's: the
//! owner binds them in a keymap layer of its own, as completion at point does
//! ([`crate::completion`]).

use crate::{BufferId, Editor};

/// What kind of thing a candidate is, which the popup shows as a coloured letter before it
/// (company-box shows an icon).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PopupKind {
    Function,
    Method,
    Constructor,
    Field,
    Variable,
    Constant,
    Class,
    Interface,
    Struct,
    Enum,
    EnumMember,
    Module,
    Property,
    Keyword,
    Snippet,
    Text,
    File,
    Folder,
    Value,
    Unit,
    Color,
    Reference,
    Event,
    Operator,
    TypeParameter,
}

impl PopupKind {
    /// The kind of an LSP `CompletionItemKind` (1 to 25).
    pub fn from_lsp(kind: i64) -> Option<PopupKind> {
        use PopupKind::*;
        Some(match kind {
            1 => Text,
            2 => Method,
            3 => Function,
            4 => Constructor,
            5 => Field,
            6 => Variable,
            7 => Class,
            8 => Interface,
            9 => Module,
            10 => Property,
            11 => Unit,
            12 => Value,
            13 => Enum,
            14 => Keyword,
            15 => Snippet,
            16 => Color,
            17 => File,
            18 => Reference,
            19 => Folder,
            20 => EnumMember,
            21 => Constant,
            22 => Struct,
            23 => Event,
            24 => Operator,
            25 => TypeParameter,
            _ => return None,
        })
    }

    /// The letter shown for it.
    pub fn letter(self) -> &'static str {
        use PopupKind::*;
        match self {
            Function => "f",
            Method => "m",
            Constructor => "c",
            Field => "F",
            Variable => "v",
            Constant => "C",
            Class => "T",
            Interface => "I",
            Struct => "S",
            Enum => "E",
            EnumMember => "e",
            Module => "M",
            Property => "p",
            Keyword => "k",
            Snippet => "s",
            Text => "t",
            File => "f",
            Folder => "d",
            Value => "V",
            Unit => "u",
            Color => "#",
            Reference => "r",
            Event => "!",
            Operator => "o",
            TypeParameter => "P",
        }
    }
}

/// One candidate.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PopupRow {
    pub kind: Option<PopupKind>,
    /// What the candidate is: the label of a completion, the character of an input method.
    pub text: String,
    /// Shown right-aligned and dimmed: a completion's detail (a type, a signature), an
    /// input method's key sequence. Empty for none.
    pub annotation: String,
}

impl PopupRow {
    pub fn new(text: impl Into<String>) -> PopupRow {
        PopupRow {
            text: text.into(),
            ..PopupRow::default()
        }
    }

    pub fn kind(mut self, kind: Option<PopupKind>) -> PopupRow {
        self.kind = kind;
        self
    }

    pub fn annotation(mut self, annotation: impl Into<String>) -> PopupRow {
        self.annotation = annotation.into();
        self
    }
}

/// A list of candidates at a place in a buffer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Popup {
    pub buffer: BufferId,
    /// The character offset the popup is anchored at: its text column starts under the
    /// character there (the start of what is being completed).
    pub anchor: usize,
    pub rows: Vec<PopupRow>,
    /// The highlighted row, if any.
    pub selected: Option<usize>,
    /// Keys being composed that are not in the buffer (an input method's sequence typed
    /// into a terminal): drawn underlined at the anchor, the rows below them.
    pub preedit: Option<String>,
}

impl Popup {
    pub fn new(buffer: BufferId, anchor: usize, rows: Vec<PopupRow>) -> Popup {
        Popup {
            buffer,
            anchor,
            rows,
            selected: None,
            preedit: None,
        }
    }

    pub fn with_preedit(mut self, keys: impl Into<String>) -> Popup {
        self.preedit = Some(keys.into());
        self
    }

    pub fn with_selected(mut self, selected: Option<usize>) -> Popup {
        self.selected = selected;
        self
    }
}

/// The popups the editor's features have set, oldest first.
#[derive(Debug, Default)]
pub(crate) struct Popups {
    shown: Vec<(String, Popup)>,
    /// Counts changes, for the engine's check of whether a frame is stale.
    generation: u64,
}

impl Editor {
    /// Show `popup` for `owner` (`None` takes it away). The popup set last is the one shown.
    pub fn set_popup(&mut self, owner: &str, popup: Option<Popup>) {
        let popups = &mut self.popups;
        let at = popups.shown.iter().position(|(o, _)| o == owner);
        match (at, popup) {
            (Some(at), Some(popup)) => {
                if popups.shown[at].1 == popup && at + 1 == popups.shown.len() {
                    return;
                }
                popups.shown.remove(at);
                popups.shown.push((owner.to_owned(), popup));
            }
            (None, Some(popup)) => popups.shown.push((owner.to_owned(), popup)),
            (Some(at), None) => {
                popups.shown.remove(at);
            }
            (None, None) => return,
        }
        popups.generation += 1;
    }

    /// Highlight row `selected` of `owner`'s popup, keeping its rows.
    pub fn select_popup_row(&mut self, owner: &str, selected: Option<usize>) {
        let popups = &mut self.popups;
        if let Some((_, popup)) = popups.shown.iter_mut().find(|(o, _)| o == owner) {
            let selected = selected.filter(|row| *row < popup.rows.len());
            if popup.selected != selected {
                popup.selected = selected;
                popups.generation += 1;
            }
        }
    }

    /// The popup to draw: the one set last, if its buffer is current.
    pub fn popup(&self) -> Option<&Popup> {
        let (_, popup) = self.popups.shown.last()?;
        (popup.buffer == self.current_buffer() && !popup.rows.is_empty()).then_some(popup)
    }

    /// `owner`'s popup, shown or not.
    pub fn popup_of(&self, owner: &str) -> Option<&Popup> {
        self.popups
            .shown
            .iter()
            .find(|(o, _)| o == owner)
            .map(|(_, popup)| popup)
    }

    /// Changes whenever what [`Editor::popup`] returns may have.
    pub fn popup_generation(&self) -> u64 {
        self.popups.generation
    }

    /// Forget the popups of a buffer that is gone.
    pub(crate) fn popups_forget(&mut self, buffer: BufferId) {
        let before = self.popups.shown.len();
        self.popups
            .shown
            .retain(|(_, popup)| popup.buffer != buffer);
        if self.popups.shown.len() != before {
            self.popups.generation += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_popup_set_last_is_shown_and_clearing_it_shows_the_one_before() {
        let mut ed = Editor::new();
        let buffer = ed.current_buffer();
        let rows = |names: &[&str]| names.iter().map(|n| PopupRow::new(*n)).collect();
        assert!(ed.popup().is_none());
        let g0 = ed.popup_generation();
        ed.set_popup(
            "lsp",
            Some(Popup::new(buffer, 0, rows(&["print", "println"]))),
        );
        assert_eq!(ed.popup().unwrap().rows.len(), 2);
        ed.set_popup("im", Some(Popup::new(buffer, 0, rows(&["→"]))));
        assert_eq!(ed.popup().unwrap().rows[0].text, "→");
        ed.select_popup_row("lsp", Some(1));
        assert_eq!(ed.popup_of("lsp").unwrap().selected, Some(1));
        ed.select_popup_row("lsp", Some(7));
        assert_eq!(ed.popup_of("lsp").unwrap().selected, None, "out of range");
        ed.set_popup("im", None);
        assert_eq!(ed.popup().unwrap().rows[0].text, "print");
        assert!(ed.popup_generation() > g0);
        let g1 = ed.popup_generation();
        ed.set_popup("lsp", Some(ed.popup_of("lsp").unwrap().clone()));
        assert_eq!(
            ed.popup_generation(),
            g1,
            "setting the same popup changes nothing"
        );
        ed.set_popup("lsp", None);
        assert!(ed.popup().is_none());
    }

    #[test]
    fn lsp_kinds_have_letters() {
        assert_eq!(PopupKind::from_lsp(3), Some(PopupKind::Function));
        assert_eq!(PopupKind::from_lsp(3).unwrap().letter(), "f");
        assert_eq!(PopupKind::from_lsp(0), None);
        assert_eq!(PopupKind::from_lsp(26), None);
    }
}
