//! The popup of candidates at point (`edom_core::Popup`), drawn over a window's text.
//!
//! It is painted straight into the scene after everything else, like company-box's child
//! frame: the style and layout engines never see it, so showing it, moving through it and
//! taking it away restyle nothing, lay out nothing and leave the text where it was. Each row
//! is a kind letter in the kind's colour, the candidate, and its annotation right-aligned
//! and dimmed; the selected row is highlighted. At most the rows `set-popup-rows` gives are
//! shown (a share of the window's height by default, decision 0047),
//! scrolled to keep the selection in view (moving only as far as needed, as company does),
//! with a scroll bar when there are more. The popup's text column starts under the anchor;
//! it goes below the anchor's line, or above it when only that side has room, and stays
//! inside the window.

use edom_core::edom_syntax::Face;
use edom_core::{BufferId, Popup, PopupKind};
use vello::kurbo::{Affine, Rect as KurboRect, RoundedRect, Stroke};
use vello::peniko::Fill;
use vello::Scene;

use crate::leaf::{one_line, pixel_rect, LONG_LINE};
use crate::text::Text;
use crate::view::{color, cut_chrome, Rect, Theme};

/// A popup row's text as one line, cut at [`LONG_LINE`] characters first (rendering R76),
/// without the format characters a language server's label may carry (R85).
fn capped_line(text: &str) -> std::borrow::Cow<'_, str> {
    let line = if text.len() <= LONG_LINE {
        one_line(text)
    } else {
        std::borrow::Cow::Owned(one_line(&cut_chrome(text)).into_owned())
    };
    if let std::borrow::Cow::Owned(cleaned) = crate::view::clean_chrome(&line) {
        return std::borrow::Cow::Owned(cleaned);
    }
    line
}

/// The popup is never wider than this many cells.
const MAX_CELLS: f32 = 80.0;

/// Where the last frame drew the popup ([`crate::Renderer::popup_rects`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupRects {
    /// The whole popup, border included.
    pub rect: Rect,
    /// One rectangle per row shown, top to bottom.
    pub rows: Vec<Rect>,
    /// Which candidate the first row shows: an index into `Popup::rows`.
    pub first: usize,
    /// The row of the selected candidate: an index into `rows`.
    pub selected: Option<usize>,
    /// It is above the anchor's line (there was no room below).
    pub above: bool,
}

/// What is kept between frames: the scroll position, for the popup it was for.
#[derive(Debug, Default)]
pub(crate) struct PopupView {
    first: usize,
    /// The buffer and anchor of the popup `first` belongs to.
    shown: Option<(BufferId, usize)>,
}

/// Where the anchor is, in frame pixels, and the box the popup must stay in.
pub(crate) struct Anchor {
    /// The left edge of the anchor character and the top of its line.
    pub x: f32,
    pub y: f32,
    /// The window's box.
    pub bounds: KurboRect,
}

fn kurbo(x0: f32, y0: f32, x1: f32, y1: f32) -> KurboRect {
    KurboRect::new(f64::from(x0), f64::from(y0), f64::from(x1), f64::from(y1))
}

/// The theme colour of a kind's letter.
fn kind_color(theme: &Theme, kind: PopupKind) -> u32 {
    use PopupKind::*;
    let face = match kind {
        Function | Method | Constructor | Event | Operator => Face::Function,
        Class | Interface | Struct | Enum | TypeParameter => Face::Type,
        Constant | EnumMember | Value | Unit | Color => Face::Constant,
        Keyword => Face::Keyword,
        Module | File | Folder | Reference => Face::Heading,
        Snippet | Text => Face::String,
        Field | Property | Variable => Face::Attribute,
    };
    theme.face(face)
}

/// The keys an input method is composing that are not in the buffer (typed into a
/// terminal): drawn at the anchor, over what is there, underlined as pending keys are in a
/// buffer.
fn paint_preedit(
    text: &mut Text,
    theme: &Theme,
    scale: f32,
    keys: &str,
    anchor: &Anchor,
    scene: &mut Scene,
) {
    let m = text.metrics();
    let keys = capped_line(keys);
    let width = text.line(&keys).caret(keys.len()).0.max(m.cell_w);
    let (x, y) = (anchor.x.round(), anchor.y.round());
    scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &anchor.bounds);
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        color(theme.background),
        None,
        &kurbo(x, y, x + width, y + m.line_h),
    );
    let at = Affine::translate((f64::from(x), f64::from(y + m.baseline)));
    crate::text::append(
        scene,
        text.styled_fragment(&keys, &[], color(theme.foreground)),
        at,
    );
    let thick = scale.round().max(1.0);
    let under = (y + m.baseline + 2.0 * thick).min(y + m.line_h - thick);
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        color(theme.foreground),
        None,
        &kurbo(x, under, x + width, under + thick),
    );
    scene.pop_layer();
}

impl PopupView {
    /// The first row to show of `len` rows, `shown` at a time, keeping `selected` in view.
    fn scroll(&mut self, popup: &Popup, shown: usize) -> usize {
        let key = (popup.buffer, popup.anchor);
        if self.shown != Some(key) {
            self.shown = Some(key);
            self.first = 0;
        }
        if let Some(selected) = popup.selected {
            if selected < self.first {
                self.first = selected;
            } else if selected >= self.first + shown {
                self.first = selected + 1 - shown;
            }
        }
        self.first = self.first.min(popup.rows.len().saturating_sub(shown));
        self.first
    }

    /// Forget the scroll position: no popup is shown.
    pub fn hidden(&mut self) {
        self.shown = None;
        self.first = 0;
    }

    /// Paint `popup` at `anchor` into `scene` and say where it went.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        text: &mut Text,
        theme: &Theme,
        scale: f32,
        frame: (f32, f32),
        popup: &Popup,
        anchor: &Anchor,
        limit: edom_core::RowLimit,
        scene: &mut Scene,
    ) -> Option<PopupRects> {
        let m = text.metrics();
        let bounds = anchor.bounds;
        let (top, bottom) = (bounds.y0 as f32, bounds.y1 as f32);
        let border = scale.round().max(1.0);
        let fits = |room: f32| ((room - 2.0 * border).max(0.0) / m.line_h).floor() as usize;
        // At most the rows the setting gives of the window's height (company's
        // `company-tooltip-limit`, decision 0047).
        let window_rows = ((bottom - top).max(0.0) / m.line_h).floor() as usize;
        let wanted = popup.rows.len().min(limit.rows(window_rows));
        let below = fits(bottom - (anchor.y + m.line_h));
        let above = fits(anchor.y - top);
        let (up, shown) = if below >= wanted {
            (false, wanted)
        } else if above >= wanted {
            (true, wanted)
        } else if above > below {
            (true, above)
        } else {
            (false, below)
        };
        if shown == 0 {
            return None;
        }
        let first = self.scroll(popup, shown);
        let visible = &popup.rows[first..first + shown];
        if let Some(keys) = &popup.preedit {
            paint_preedit(text, theme, scale, keys, anchor, scene);
        }

        // Columns: padding, kind letter, the candidate, a gap, the annotation, padding.
        let pad = (m.cell_w * 0.5).round();
        let kinds = visible.iter().any(|row| row.kind.is_some());
        let kind_w = if kinds { 2.0 * m.cell_w } else { 0.0 };
        let width_of = |text: &mut Text, s: &str| -> f32 {
            if s.is_empty() {
                return 0.0;
            }
            let s = capped_line(s);
            text.line(&s).caret(s.len()).0
        };
        let mut label_w: f32 = 0.0;
        let mut note_w: f32 = 0.0;
        for row in visible {
            label_w = label_w.max(width_of(text, &row.text));
            note_w = note_w.max(width_of(text, &row.annotation));
        }
        let gap = if note_w > 0.0 { 2.0 * m.cell_w } else { 0.0 };
        let bar_w = if popup.rows.len() > shown {
            (m.cell_w * 0.5).round().max(2.0)
        } else {
            0.0
        };
        let max_w = (bounds.width() as f32).min(MAX_CELLS * m.cell_w);
        let inner_w = pad + kind_w + label_w + gap + note_w + pad + bar_w;
        let width = (inner_w + 2.0 * border).min(max_w).max(4.0 * m.cell_w);
        let height = shown as f32 * m.line_h + 2.0 * border;

        // The candidates' column starts under the anchor; the popup stays in the window.
        let mut x = (anchor.x - border - pad - kind_w).round();
        x = x.min(bounds.x1 as f32 - width).max(bounds.x0 as f32);
        let y = if up {
            anchor.y - height
        } else {
            anchor.y + m.line_h
        }
        .round();

        let palette = theme.palette();
        let background = color(palette.popup_background);
        let edge = color(palette.border);
        let dim = color(palette.dim);
        let selected_bg = color(theme.selection);
        let foreground = color(theme.foreground);

        let outer = kurbo(x, y, x + width, y + height);
        scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &bounds);
        let radius = f64::from(2.0 * border);
        scene.fill(
            Fill::NonZero,
            Affine::IDENTITY,
            background,
            None,
            &RoundedRect::from_rect(outer, radius),
        );
        let inner = kurbo(
            x + border,
            y + border,
            x + width - border,
            y + height - border,
        );
        let mut rows = Vec::with_capacity(shown);
        let mut selected_row = None;
        let text_x = inner.x0 as f32 + pad + kind_w;
        let note_right = inner.x1 as f32 - pad - bar_w;
        for (i, row) in visible.iter().enumerate() {
            let row_top = inner.y0 as f32 + i as f32 * m.line_h;
            let row_rect = kurbo(
                inner.x0 as f32,
                row_top,
                inner.x1 as f32 - bar_w,
                row_top + m.line_h,
            );
            let index = first + i;
            if popup.selected == Some(index) {
                scene.fill(
                    Fill::NonZero,
                    Affine::IDENTITY,
                    selected_bg,
                    None,
                    &row_rect,
                );
                selected_row = Some(i);
            }
            rows.extend(pixel_rect(
                frame,
                row_rect.x0 as f32,
                row_top,
                row_rect.width() as f32,
                m.line_h,
            ));
            let baseline = f64::from(row_top + m.baseline);
            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &row_rect);
            if let Some(kind) = row.kind {
                let at = Affine::translate((f64::from(inner.x0 as f32 + pad), baseline));
                let letter = kind.letter();
                let tint = color(kind_color(theme, kind));
                crate::text::append(scene, text.styled_fragment(letter, &[], tint), at);
            }
            let label = capped_line(&row.text);
            let label_end = text_x + width_of(text, &label);
            if !label.is_empty() {
                let at = Affine::translate((f64::from(text_x), baseline));
                crate::text::append(scene, text.styled_fragment(&label, &[], foreground), at);
            }
            if !row.annotation.is_empty() {
                let note = capped_line(&row.annotation);
                let w = width_of(text, &note);
                // Right-aligned; when there is no room, it starts after the candidate and
                // is cut at the edge.
                let left = (note_right - w).max(label_end + m.cell_w);
                if left < note_right {
                    let clip = kurbo(left, row_top, note_right, row_top + m.line_h);
                    scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &clip);
                    let at = Affine::translate((f64::from(left), baseline));
                    crate::text::append(scene, text.styled_fragment(&note, &[], dim), at);
                    scene.pop_layer();
                }
            }
            scene.pop_layer();
        }
        // The scroll bar: where the rows shown are among all of them.
        if bar_w > 0.0 {
            let track = kurbo(
                inner.x1 as f32 - bar_w,
                inner.y0 as f32,
                inner.x1 as f32,
                inner.y1 as f32,
            );
            let len = popup.rows.len() as f32;
            let span = track.height() as f32;
            let thumb_top = track.y0 as f32 + span * first as f32 / len;
            let thumb_h = (span * shown as f32 / len).max(m.line_h * 0.5);
            let thumb = kurbo(
                track.x0 as f32,
                thumb_top,
                track.x1 as f32,
                (thumb_top + thumb_h).min(track.y1 as f32),
            );
            scene.fill(Fill::NonZero, Affine::IDENTITY, edge, None, &thumb);
        }
        scene.stroke(
            &Stroke::new(f64::from(border)),
            Affine::IDENTITY,
            edge,
            None,
            &RoundedRect::from_rect(outer.inset(-f64::from(border) / 2.0), radius),
        );
        scene.pop_layer();
        Some(PopupRects {
            rect: pixel_rect(frame, x, y, width, height)?,
            rows,
            first,
            selected: selected_row,
            above: up,
        })
    }
}
