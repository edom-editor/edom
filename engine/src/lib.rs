//! The engine: everything a front end needs that does not depend on a window system.
//!
//! A front end turns its host's key events into [`KeyChord`]s, tells the engine its size and
//! scale, gives it somewhere to draw and wakes it when the Lisp runtime has something to say.
//! [`Engine`] is the facade for that: it owns a [`Session`] (the editor and its Lisp host) and a
//! [`Renderer`]. See `docs/engine.md`.
//!
//! Rendering is GPU-accelerated: parley lays text out and vello draws it through wgpu (Metal).
//! There are two ways to get a frame out. [`Engine::render_to_frame`] draws offscreen and reads
//! the pixels back into a [`Frame`], for hosts that want CPU pixels (a canvas, a test, the
//! bench). [`Engine::render_to_surface`] draws straight to a [`WindowSurface`] made from
//! anything wgpu can make a surface from ([`SurfaceTarget`]).
//!
//! The crate re-exports the parts of `edom-core`, `edom-lisp-host` and `edom-protocol` that a
//! front end uses, and the three crates themselves for anything else, so a front end depends on
//! `petra` alone.

use std::time::{Duration, Instant};

mod bar;
mod border;
mod boxes;
mod chrome;
mod damage;
mod document;
mod engine;
mod glyphs;
mod gpu;
mod html;
pub mod keys;
mod leaf;
mod modeline;
mod popup;
mod render;
pub mod root;
mod scroll;
mod termgrid;
mod text;
mod view;
mod which_key;
mod windows;

/// For the tests of packages and distributions outside this crate (decision 0182): the
/// selected window's mode line as drawn, without a renderer.
#[doc(hidden)]
pub mod testing {
    use edom_core::Editor;

    /// A piece of a segment of the mode line as drawn: its segment's name, text, colour,
    /// side and icon.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ShownPart {
        pub name: &'static str,
        pub text: String,
        /// Its face's colour, `0xRRGGBB`, if its face has one.
        pub color: Option<u32>,
        /// After the buffer's name, rather than at the right end.
        pub left: bool,
        pub icon: Option<&'static str>,
    }

    /// The segments the core and the packages show on the selected window's mode line.
    pub fn mode_line_parts(editor: &Editor) -> Vec<ShownPart> {
        crate::view::mode_line_text(editor)
            .segments
            .into_iter()
            .map(|s| ShownPart {
                name: s.name,
                text: s.text,
                color: s.color,
                left: s.left,
                icon: s.icon,
            })
            .collect()
    }

    /// The right end of the selected window's mode line as plain text, then the mode.
    pub fn mode_line_right_text(editor: &Editor) -> String {
        crate::view::mode_line_text(editor).right_text()
    }
}

pub use border::{Border, Pointer, BORDER_ZONE, DOUBLE_CLICK, MIN_COLUMNS, MIN_LINES};
pub use boxes::LayoutStats;
pub use engine::{Drawn, Engine, Requests, ShareOrder, WebSurface, WheelDelta, WHEEL_LINES};
pub use glyphs::{GlyphAtlasInfo, GlyphStats};
pub use gpu::{PresentMode, RenderError, WindowSurface};
pub use html::{install_commands, parse_html, view_html, HtmlParser, VIEW_HTML};
pub use modeline::ModeLinePart;
pub use popup::PopupRects;
pub use render::{RenderTimings, Renderer};
pub use termgrid::{AtlasInfo, TerminalPane, TerminalStats};
pub use text::monospace_families;
pub use view::{
    FrameStats, Hit, ModeLine, PromptRects, Rect, Theme, WorkspaceMark, DEFAULT_FONT_SIZE,
    MAX_WORKSPACE_MARKS,
};
pub use windows::{PageSurface, WindowFrame};

pub use edom_core::{
    Appearance, BufferId, Editor, EvilState, KeyOutcome, RuleListEvent, Selection, ThemeChoice,
    WebCommand, WebEvent, WebPhase,
};
pub use edom_lisp_host::{
    HostConfig, HostError, InvokeOutcome, LispHost, Session, SessionOutcome, StartingSession, Waker,
};
pub use edom_protocol::{
    InvokeId, Key, KeyChord, KeyParseError, KeySeq, Modifiers, NamedKey, WireError,
};
/// The terminal crate, whose `GridSnapshot` is what [`Engine::set_terminal_grid`] draws.
pub use edom_terminal;
/// The crates behind the engine, for the parts of their APIs not re-exported above.
pub use {edom_core, edom_lisp_host, edom_protocol};

/// The `raw-window-handle` crate, whose traits a window type implements to be a
/// [`SurfaceTarget`].
pub use vello::wgpu::rwh;
/// What a window surface can be created from: anything that provides a raw window handle and a
/// raw display handle ([`rwh::HasWindowHandle`] and [`rwh::HasDisplayHandle`]) and can be
/// owned, such as an `Arc` of a winit window. See [`Engine::create_surface`].
pub use vello::wgpu::SurfaceTarget;

/// A CPU pixel buffer: `width * height` pixels, row-major from the top-left, `0x00RRGGBB`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Frame {
    pub fn new(width: u32, height: u32) -> Frame {
        Frame {
            width,
            height,
            pixels: vec![0; width as usize * height as usize],
        }
    }

    /// The frame as an uncompressed 24-bit BMP file.
    pub fn to_bmp(&self) -> Vec<u8> {
        // Bottom-up rows padded to four bytes.
        let (w, h) = (self.width as usize, self.height as usize);
        let row = (w * 3).div_ceil(4) * 4;
        let mut out = Vec::with_capacity(54 + row * h);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((54 + row * h) as u32).to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(h as i32).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&[0; 24]);
        for y in (0..h).rev() {
            for x in 0..w {
                let p = self.pixels[y * w + x];
                out.extend_from_slice(&[p as u8, (p >> 8) as u8, (p >> 16) as u8]);
            }
            out.resize(out.len() + row - w * 3, 0);
        }
        out
    }
}

/// Timing of one rendered frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameTiming {
    /// When the input event that caused this frame was received, if one did. If several inputs
    /// arrived before the frame, this is the earliest.
    pub input_at: Option<Instant>,
    /// When rendering started.
    pub render_start: Instant,
    /// CPU time spent on the frame before the GPU took over: text layout, scene encoding and
    /// submission ([`RenderTimings::cpu`]).
    pub render: Duration,
    /// When the frame was handed to the window system, or, for a frame rendered into a
    /// [`Frame`], when its pixels had been read back; for a frame only submitted offscreen
    /// (`submit_offscreen`, the gate's), when the submission returned.
    pub presented_at: Instant,
}

impl FrameTiming {
    /// Time from the input event to the frame being handed to the window system.
    pub fn input_to_present(&self) -> Option<Duration> {
        self.input_at
            .map(|at| self.presented_at.saturating_duration_since(at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bmp_rows_are_bottom_up_and_padded() {
        let frame = Frame {
            width: 1,
            height: 2,
            pixels: vec![0x0011_2233, 0x00AA_BBCC],
        };
        let bmp = frame.to_bmp();
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(bmp.len(), 54 + 2 * 4);
        assert_eq!(bmp[54..], [0xCC, 0xBB, 0xAA, 0, 0x33, 0x22, 0x11, 0]);
    }
}
