//! Every `unsafe` block of the crate: the calls into libghostty-vt, the one closure that
//! runs between `fork` and `exec`, and the few C library calls the safe standard library
//! has no form of (the user and group databases, local time), at the end.
//!
//! # Why the calls are sound
//!
//! The declarations below are written by hand from the headers of libghostty-vt 1.0.1
//! (`include/ghostty/vt/*.h`). The library promises a C ABI that only grows within 1.x: no
//! function, type or enum value is removed, resized or re-typed. The fixed-layout structs
//! are checked against their documented sizes at compile time below, and against the
//! library's own description of its types (`ghostty_type_json`) in `tests/state.rs`.
//!
//! The general argument for the blocks:
//!
//! - **Handles.** A [`Terminal`] owns one terminal, one render state and one row iterator,
//!   made together in [`Terminal::new`] and freed together in `Drop`. They are private, never
//!   null and never handed out, so every call receives live handles of the right kind.
//! - **Borrowed data.** The library lends pointers that are "valid until the next mutating
//!   terminal call" (a grid reference, a title). Every function here that receives one
//!   copies what it needs into owned Rust values before it returns, and makes no mutating
//!   call in between. Nothing borrowed from the library leaves this module.
//! - **Out parameters.** The functions that fill a value by key (`ghostty_terminal_get`,
//!   `ghostty_cell_get`, ...) are always given a pointer to an initialised local of the type
//!   the header documents for that key. Enums come back as C `int` and are matched, never
//!   transmuted, so a value this code does not know cannot become an invalid Rust enum.
//! - **Callbacks.** The library calls back only during `ghostty_terminal_vt_write`, on the
//!   calling thread. The callbacks touch nothing but the [`Effects`] the userdata pointer
//!   names, which no Rust reference is live to during the write (see [`Terminal::feed`]),
//!   and they never call into the library, which is not reentrant.
//! - **Threads.** A terminal has no thread affinity (the library documents use from an IO
//!   thread and a render thread under a lock, `render.h`), but it has no locking of its
//!   own. `Terminal` is therefore `Send` and not `Sync`: one owner at a time, and sharing
//!   needs a `Mutex` around it.

use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::{self, NonNull};

use crate::{
    Attention, Cell, Color, Cursor, Dirty, Error, Point, PromptEvent, Row, RowPrompt, Screen,
    Semantic, Space, Style, Underline, Width,
};

// ---- Types of the C ABI -------------------------------------------------------------------

#[repr(C)]
struct TerminalImpl {
    _opaque: [u8; 0],
}
#[repr(C)]
struct RenderStateImpl {
    _opaque: [u8; 0],
}
#[repr(C)]
struct RowIteratorImpl {
    _opaque: [u8; 0],
}

/// `GhosttyResult`: zero is success, errors are negative.
type RawResult = c_int;
const SUCCESS: RawResult = 0;
const OUT_OF_MEMORY: RawResult = -1;
const INVALID_VALUE: RawResult = -2;
const OUT_OF_SPACE: RawResult = -3;

/// `GhosttyString`: borrowed bytes.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawString {
    ptr: *const u8,
    len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawCoordinate {
    x: u16,
    y: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
union RawPointValue {
    coordinate: RawCoordinate,
    _padding: [u64; 2],
}

/// `GhosttyPoint`.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawPoint {
    tag: c_int,
    value: RawPointValue,
}

/// `GhosttyGridRef`: names one cell until the terminal is next changed.
#[repr(C)]
#[derive(Clone, Copy)]
struct RawGridRef {
    node: *mut c_void,
    x: u16,
    y: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawRgb {
    r: u8,
    g: u8,
    b: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
union RawStyleColorValue {
    palette: u8,
    rgb: RawRgb,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawStyleColor {
    tag: u8,
    value: RawStyleColorValue,
}

/// `GhosttyStyle`: "16 bytes on every platform and will not change".
#[repr(C)]
#[derive(Clone, Copy)]
struct RawStyle {
    fg: RawStyleColor,
    bg: RawStyleColor,
    underline_color: RawStyleColor,
    flags: u16,
    reserved: u16,
}

/// `GhosttyTerminalSemanticPrompt`: "a frozen layout", 48 bytes on 64-bit targets.
#[repr(C)]
struct RawSemanticPrompt {
    kind: c_int,
    prompt_kind: c_int,
    has_exit_code: bool,
    exit_code: i32,
    command: RawString,
    error: RawString,
}

/// `GhosttyTerminalDesktopNotification`: "a frozen layout and will never gain fields", 32
/// bytes on 64-bit targets.
#[repr(C)]
struct RawDesktopNotification {
    title: RawString,
    body: RawString,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<RawDesktopNotification>() == 32);
const _: () = assert!(size_of::<RawStyle>() == 16);
const _: () = assert!(size_of::<RawStyleColor>() == 4);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<RawSemanticPrompt>() == 48);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<RawPoint>() == 24 && size_of::<RawGridRef>() == 16);

// Keys and values, with the header's names in comments.
const POINT_TAG_ACTIVE: c_int = 0;
const POINT_TAG_VIEWPORT: c_int = 1;
const POINT_TAG_SCREEN: c_int = 2;
const POINT_TAG_HISTORY: c_int = 3;

const OPT_USERDATA: c_int = 1; // GHOSTTY_TERMINAL_OPT_USERDATA, void*
const OPT_WRITE_PTY: c_int = 2; // GhosttyTerminalWritePtyFn
const OPT_BELL: c_int = 3; // GhosttyTerminalBellFn
const OPT_DESKTOP_NOTIFICATION: c_int = 30; // GhosttyTerminalDesktopNotificationFn
const OPT_SEMANTIC_PROMPT: c_int = 43; // GhosttyTerminalSemanticPromptFn

const DATA_COLS: c_int = 1; // uint16_t
const DATA_ROWS: c_int = 2; // uint16_t
const DATA_CURSOR_X: c_int = 3; // uint16_t
const DATA_CURSOR_Y: c_int = 4; // uint16_t
const DATA_CURSOR_PENDING_WRAP: c_int = 5; // bool
const DATA_ACTIVE_SCREEN: c_int = 6; // GhosttyTerminalScreen
const DATA_CURSOR_VISIBLE: c_int = 7; // bool
const DATA_TITLE: c_int = 12; // GhosttyString, borrowed
const DATA_PWD: c_int = 13; // GhosttyString, borrowed
const DATA_SCROLLBACK_ROWS: c_int = 15; // size_t

const CELL_DATA_WIDE: c_int = 3; // GhosttyCellWide
const CELL_DATA_HAS_HYPERLINK: c_int = 7; // bool
const CELL_DATA_SEMANTIC_CONTENT: c_int = 9; // GhosttyCellSemanticContent

const ROW_DATA_WRAP: c_int = 1; // bool
const ROW_DATA_WRAP_CONTINUATION: c_int = 2; // bool
const ROW_DATA_SEMANTIC_PROMPT: c_int = 6; // GhosttyRowSemanticPrompt

const RENDER_DATA_DIRTY: c_int = 3; // GhosttyRenderStateDirty
const RENDER_DATA_ROW_ITERATOR: c_int = 4; // GhosttyRenderStateRowIterator
const RENDER_DIRTY_FULL: c_int = 2;

const STYLE_COLOR_PALETTE: u8 = 1;
const STYLE_COLOR_RGB: u8 = 2;

type WritePtyFn = unsafe extern "C" fn(*mut TerminalImpl, *mut c_void, *const u8, usize);
type SemanticPromptFn =
    unsafe extern "C" fn(*mut TerminalImpl, *mut c_void, *const RawSemanticPrompt);
type BellFn = unsafe extern "C" fn(*mut TerminalImpl, *mut c_void);
type DesktopNotificationFn =
    unsafe extern "C" fn(*mut TerminalImpl, *mut c_void, *const RawDesktopNotification);

extern "C" {
    fn ghostty_version() -> *const c_char;
    fn ghostty_type_json() -> *const c_char;

    fn ghostty_terminal_new(
        allocator: *const c_void,
        terminal: *mut *mut TerminalImpl,
        cols: u16,
        rows: u16,
    ) -> RawResult;
    fn ghostty_terminal_free(terminal: *mut TerminalImpl);
    fn ghostty_terminal_resize(
        terminal: *mut TerminalImpl,
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    ) -> RawResult;
    fn ghostty_terminal_set(
        terminal: *mut TerminalImpl,
        option: c_int,
        value: *const c_void,
    ) -> RawResult;
    fn ghostty_terminal_vt_write(terminal: *mut TerminalImpl, data: *const u8, len: usize);
    fn ghostty_terminal_get(
        terminal: *mut TerminalImpl,
        data: c_int,
        out: *mut c_void,
    ) -> RawResult;
    fn ghostty_terminal_grid_ref(
        terminal: *mut TerminalImpl,
        point: RawPoint,
        out_ref: *mut RawGridRef,
    ) -> RawResult;

    fn ghostty_grid_ref_cell(grid_ref: *const RawGridRef, out_cell: *mut u64) -> RawResult;
    fn ghostty_grid_ref_row(grid_ref: *const RawGridRef, out_row: *mut u64) -> RawResult;
    fn ghostty_grid_ref_graphemes(
        grid_ref: *const RawGridRef,
        buf: *mut u32,
        buf_len: usize,
        out_written: *mut usize,
    ) -> RawResult;
    fn ghostty_grid_ref_hyperlink_uri(
        grid_ref: *const RawGridRef,
        buf: *mut u8,
        buf_len: usize,
        out_written: *mut usize,
    ) -> RawResult;
    fn ghostty_grid_ref_style(grid_ref: *const RawGridRef, out_style: *mut RawStyle) -> RawResult;

    fn ghostty_cell_get(cell: u64, data: c_int, out: *mut c_void) -> RawResult;
    fn ghostty_row_get(row: u64, data: c_int, out: *mut c_void) -> RawResult;

    fn ghostty_render_state_new(
        allocator: *const c_void,
        state: *mut *mut RenderStateImpl,
    ) -> RawResult;
    fn ghostty_render_state_free(state: *mut RenderStateImpl);
    fn ghostty_render_state_update(
        state: *mut RenderStateImpl,
        terminal: *mut TerminalImpl,
    ) -> RawResult;
    fn ghostty_render_state_clean(state: *mut RenderStateImpl) -> RawResult;
    fn ghostty_render_state_get(
        state: *mut RenderStateImpl,
        data: c_int,
        out: *mut c_void,
    ) -> RawResult;
    fn ghostty_render_state_row_iterator_new(
        allocator: *const c_void,
        out_iterator: *mut *mut RowIteratorImpl,
    ) -> RawResult;
    fn ghostty_render_state_row_iterator_free(iterator: *mut RowIteratorImpl);
    fn ghostty_render_state_row_iterator_next_dirty(
        iterator: *mut RowIteratorImpl,
        out_y: *mut u16,
    ) -> bool;
}

fn check(result: RawResult) -> Result<(), Error> {
    match result {
        SUCCESS => Ok(()),
        OUT_OF_MEMORY => Err(Error::OutOfMemory),
        INVALID_VALUE => Err(Error::InvalidValue),
        other => Err(Error::Other(other)),
    }
}

// ---- The library itself -------------------------------------------------------------------

/// The version of the linked library, such as `1.0.1`.
pub fn library_version() -> String {
    // SAFETY: `ghostty_version` takes nothing and returns a NUL-terminated string that
    // lives as long as the process (build_info.h).
    let version = unsafe { CStr::from_ptr(ghostty_version()) };
    version.to_string_lossy().into_owned()
}

/// The library's description of the sizes and fields of its public types, as JSON. Used
/// to check the hand-written declarations of this crate against the linked library.
pub fn type_layouts_json() -> String {
    // SAFETY: as for `ghostty_version`: no arguments, and "the returned pointer is valid
    // for the lifetime of the process" (types.h).
    let json = unsafe { CStr::from_ptr(ghostty_type_json()) };
    json.to_string_lossy().into_owned()
}

/// Sizes of this module's `repr(C)` types, by the C name, for the same check.
#[doc(hidden)]
pub fn declared_sizes() -> Vec<(&'static str, usize)> {
    vec![
        ("GhosttyString", size_of::<RawString>()),
        ("GhosttyPointCoordinate", size_of::<RawCoordinate>()),
        ("GhosttyPoint", size_of::<RawPoint>()),
        ("GhosttyGridRef", size_of::<RawGridRef>()),
        ("GhosttyColorRgb", size_of::<RawRgb>()),
        ("GhosttyStyleColor", size_of::<RawStyleColor>()),
        ("GhosttyStyle", size_of::<RawStyle>()),
        (
            "GhosttyTerminalSemanticPrompt",
            size_of::<RawSemanticPrompt>(),
        ),
        (
            "GhosttyTerminalDesktopNotification",
            size_of::<RawDesktopNotification>(),
        ),
    ]
}

// ---- Effects: what the library reports through callbacks ----------------------------------

/// Filled by the callbacks during a write, emptied by the `take_` methods.
#[derive(Default)]
struct Effects {
    replies: Vec<u8>,
    prompts: Vec<PromptEvent>,
    /// Bells and notifications, the last [`ATTENTION_KEPT`] of them.
    attention: Vec<Attention>,
    /// The program asked for synchronized output (mode 2026) and has not ended it.
    held: bool,
    /// What a colour scheme query is answered (`Terminal::set_colors`); light by default.
    dark: bool,
}

/// At most this many bells and notifications wait for [`Terminal::take_attention`]: a
/// program that rings in a loop costs no more than that.
const ATTENTION_KEPT: usize = 16;

impl Effects {
    fn attend(&mut self, attention: Attention) {
        if self.attention.len() >= ATTENTION_KEPT {
            self.attention.remove(0);
        }
        self.attention.push(attention);
    }
}

/// Copy a borrowed string of the library.
///
/// # Safety
/// `string` must have come from the library and still be valid: `ptr` names `len`
/// readable bytes, or `len` is zero.
unsafe fn copy_string(string: RawString) -> String {
    if string.len == 0 || string.ptr.is_null() {
        return String::new();
    }
    // SAFETY: by this function's contract the pointer names `len` initialised bytes; they
    // are copied before this returns.
    let bytes = unsafe { std::slice::from_raw_parts(string.ptr, string.len) };
    String::from_utf8_lossy(bytes).into_owned()
}

/// `GhosttyTerminalWritePtyFn`: the terminal answers a query of the program.
unsafe extern "C" fn on_write_pty(
    _terminal: *mut TerminalImpl,
    userdata: *mut c_void,
    data: *const u8,
    len: usize,
) {
    if userdata.is_null() || data.is_null() || len == 0 {
        return;
    }
    // SAFETY: the userdata is the `Effects` this terminal was given in `Terminal::new`,
    // alive until `Drop`; the library calls back only inside `ghostty_terminal_vt_write`,
    // during which `Terminal::feed` holds no reference to it. `data` names `len` bytes
    // "valid for the duration of the call" (terminal.h), copied here.
    unsafe {
        let effects = &mut *userdata.cast::<Effects>();
        effects
            .replies
            .extend_from_slice(std::slice::from_raw_parts(data, len));
    }
}

/// `GhosttyTerminalSemanticPromptFn`: the shell marked a step of a command (OSC 133).
unsafe extern "C" fn on_semantic_prompt(
    _terminal: *mut TerminalImpl,
    userdata: *mut c_void,
    event: *const RawSemanticPrompt,
) {
    if userdata.is_null() || event.is_null() {
        return;
    }
    // SAFETY: userdata as in `on_write_pty`. `event` points to a struct of the frozen
    // layout declared above, and "it and its strings are only valid during the call"
    // (terminal.h): the strings are copied before returning.
    unsafe {
        let effects = &mut *userdata.cast::<Effects>();
        let event = &*event;
        let prompt = match event.kind {
            1 => PromptEvent::PromptStart,
            2 => PromptEvent::InputStart,
            3 => {
                let command = copy_string(event.command);
                PromptEvent::OutputStart {
                    command: (!command.is_empty()).then_some(command),
                }
            }
            4 => PromptEvent::CommandEnd {
                exit_code: event.has_exit_code.then_some(event.exit_code),
            },
            // "More kinds may be added in later versions, so ignore any kind you don't
            // handle."
            _ => return,
        };
        effects.prompts.push(prompt);
    }
}

/// `GhosttyTerminalBellFn`: the program wrote BEL.
unsafe extern "C" fn on_bell(_terminal: *mut TerminalImpl, userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: userdata as in `on_write_pty`: the terminal's `Effects`, alive until `Drop`,
    // with no Rust reference to it live during the write that calls back.
    let effects = unsafe { &mut *userdata.cast::<Effects>() };
    effects.attend(Attention::Bell);
}

/// `GhosttyTerminalDesktopNotificationFn`: the program asked for a desktop notification
/// (OSC 9 or OSC 777).
unsafe extern "C" fn on_desktop_notification(
    _terminal: *mut TerminalImpl,
    userdata: *mut c_void,
    notification: *const RawDesktopNotification,
) {
    if userdata.is_null() || notification.is_null() {
        return;
    }
    // SAFETY: userdata as in `on_write_pty`. `notification` points to a struct of the
    // frozen layout declared above whose "strings are borrowed and only valid until the
    // callback returns" (terminal.h): they are copied before returning.
    unsafe {
        let effects = &mut *userdata.cast::<Effects>();
        let notification = &*notification;
        let title = copy_string(notification.title);
        let body = copy_string(notification.body);
        effects.attend(Attention::Notification { title, body });
    }
}

// ---- Terminal -----------------------------------------------------------------------------

/// A terminal: a grid, a cursor, a scrollback and modes, changed by the bytes fed to it.
pub struct Terminal {
    raw: NonNull<TerminalImpl>,
    render: NonNull<RenderStateImpl>,
    rows: NonNull<RowIteratorImpl>,
    /// From `Box::into_raw`; also the terminal's userdata. Freed in `Drop`.
    effects: NonNull<Effects>,
    /// Whether the program chose the cursor's shape (R177).
    shapes: crate::shape_request::ShapeRequests,
}

// SAFETY: a terminal, its render state and its iterator are heap objects of the library
// with no thread affinity (see the module comment), and the `Effects` box is owned.
// Moving the whole to another thread is sound; sharing is not offered (`Terminal` is not
// `Sync`, since the raw pointers make it so).
unsafe impl Send for Terminal {}

impl Terminal {
    /// A terminal of `cols` by `rows` cells, with the library's defaults (scrollback
    /// limit, palette). Sizes of zero are an error.
    pub fn new(cols: u16, rows: u16) -> Result<Terminal, Error> {
        let mut raw: *mut TerminalImpl = ptr::null_mut();
        // SAFETY: a null allocator selects the library's default one, and the out pointer
        // is a valid place for a handle (terminal.h).
        let made = unsafe { check(ghostty_terminal_new(ptr::null(), &mut raw, cols, rows)) };
        match (made, NonNull::new(raw)) {
            (Ok(()), Some(raw)) => Terminal::wrap(raw),
            (made, _) => {
                // SAFETY: `ghostty_terminal_free` accepts NULL and anything made is freed
                // once and not used again.
                unsafe { ghostty_terminal_free(raw) };
                Err(made.err().unwrap_or(Error::OutOfMemory))
            }
        }
    }

    /// A terminal brought back from the bytes [`Terminal::snapshot`] gave: its screens,
    /// scrollback, cursor, modes, palette, title, directory and parser state, as they
    /// were (snapshot.h). What is not part of a snapshot is set again by the caller: the
    /// scrollback limit, the terminfo name and the colours of
    /// [`Terminal::set_colors`]'s scheme answer (light until set).
    pub fn restore(bytes: &[u8]) -> Result<Terminal, Error> {
        let mut decoder: *mut SnapshotDecoderImpl = ptr::null_mut();
        let mut raw: *mut TerminalImpl = ptr::null_mut();
        // SAFETY: a null allocator selects the default one. The decoder borrows `bytes`,
        // which outlive it: it is freed at the end of this block, after the one decode
        // call. On success the terminal is the caller's (it outlives the decoder,
        // "this does not release your ownership of a terminal returned by decode"); on
        // error it is set to NULL.
        let made = unsafe {
            let made = check(ghostty_snapshot_decoder_new_buf(
                ptr::null(),
                &mut decoder,
                bytes.as_ptr(),
                bytes.len(),
            ))
            .and_then(|()| {
                if decoder.is_null() {
                    Err(Error::OutOfMemory)
                } else {
                    check(ghostty_snapshot_decoder_decode(decoder, &mut raw))
                }
            });
            ghostty_snapshot_decoder_free(decoder);
            made
        };
        match (made, NonNull::new(raw)) {
            (Ok(()), Some(raw)) => Terminal::wrap(raw),
            (made, _) => {
                // SAFETY: as in `new`.
                unsafe { ghostty_terminal_free(raw) };
                Err(made.err().unwrap_or(Error::InvalidValue))
            }
        }
    }

    /// The complete state of the terminal as bytes for [`Terminal::restore`]: both
    /// screens, the scrollback, the cursor, modes, palette, title, directory and an
    /// unfinished escape sequence (with [`Terminal::set_continuation_limit`] set before
    /// the bytes that began it). The format is the library's and is versioned by it.
    pub fn snapshot(&mut self) -> Result<Vec<u8>, Error> {
        let mut out: *mut u8 = ptr::null_mut();
        let mut len = 0usize;
        // SAFETY: a live handle, not written to during the call (`&mut self`). The
        // output was allocated by the default allocator (null), is copied, and is freed
        // with the same allocator and its length.
        unsafe {
            let result = check(ghostty_snapshot_encode_alloc(
                self.raw.as_ptr(),
                ptr::null(),
                &mut out,
                &mut len,
            ));
            let bytes = if result.is_ok() && !out.is_null() {
                std::slice::from_raw_parts(out, len).to_vec()
            } else {
                Vec::new()
            };
            if !out.is_null() {
                ghostty_free(ptr::null(), out, len);
            }
            result.map(|()| bytes)
        }
    }

    /// Keep up to `bytes` of an escape sequence or UTF-8 character that a feed left
    /// unfinished, so that [`Terminal::snapshot`] works between any two feeds. Zero turns
    /// it off (the default): a snapshot then fails while a sequence is unfinished.
    pub fn set_continuation_limit(&mut self, bytes: usize) -> Result<(), Error> {
        // SAFETY: a live handle; the option takes a pointer to a size_t read during the
        // call (terminal.h, `GHOSTTY_TERMINAL_OPT_CONTINUATION_MAX_BYTES`).
        check(unsafe {
            ghostty_terminal_set(
                self.raw.as_ptr(),
                OPT_CONTINUATION_MAX_BYTES,
                ptr::from_ref(&bytes).cast(),
            )
        })
    }

    /// Give a terminal handle its render state, row iterator and callbacks: the rest of
    /// what a `Terminal` owns. Takes the handle: it is freed on error.
    fn wrap(raw: NonNull<TerminalImpl>) -> Result<Terminal, Error> {
        let mut render: *mut RenderStateImpl = ptr::null_mut();
        let mut iterator: *mut RowIteratorImpl = ptr::null_mut();
        // SAFETY: a null allocator selects the library's default one, and each out
        // pointer is a valid place for a handle (render.h).
        let made = unsafe {
            check(ghostty_render_state_new(ptr::null(), &mut render)).and_then(|()| {
                check(ghostty_render_state_row_iterator_new(
                    ptr::null(),
                    &mut iterator,
                ))
            })
        };
        let (Ok(()), Some(render), Some(iterator)) =
            (made, NonNull::new(render), NonNull::new(iterator))
        else {
            // SAFETY: whatever was made is freed once and not used again; the three free
            // functions accept NULL for what was not.
            unsafe {
                ghostty_render_state_row_iterator_free(iterator);
                ghostty_render_state_free(render);
                ghostty_terminal_free(raw.as_ptr());
            }
            return Err(made.err().unwrap_or(Error::OutOfMemory));
        };

        // From here `Drop` frees everything, also on the early return below.
        let terminal = Terminal {
            raw,
            render,
            rows: iterator,
            effects: NonNull::from(Box::leak(Box::<Effects>::default())),
            shapes: crate::shape_request::ShapeRequests::default(),
        };
        // SAFETY: a live handle. For `ghostty_terminal_set`, pointer-typed options
        // (userdata, callbacks) are "passed directly" as the value (terminal.h). The
        // userdata is the leaked box, which outlives the terminal (`Drop` frees the
        // terminal first), and the callbacks have exactly the documented signatures.
        unsafe {
            check(ghostty_terminal_set(
                raw.as_ptr(),
                OPT_USERDATA,
                terminal.effects.as_ptr().cast::<c_void>(),
            ))?;
            check(ghostty_terminal_set(
                raw.as_ptr(),
                OPT_WRITE_PTY,
                on_write_pty as WritePtyFn as *const c_void,
            ))?;
            check(ghostty_terminal_set(
                raw.as_ptr(),
                OPT_SEMANTIC_PROMPT,
                on_semantic_prompt as SemanticPromptFn as *const c_void,
            ))?;
            check(ghostty_terminal_set(
                raw.as_ptr(),
                OPT_BELL,
                on_bell as BellFn as *const c_void,
            ))?;
            check(ghostty_terminal_set(
                raw.as_ptr(),
                OPT_DESKTOP_NOTIFICATION,
                on_desktop_notification as DesktopNotificationFn as *const c_void,
            ))?;
            check(ghostty_terminal_set(
                raw.as_ptr(),
                OPT_RENDER_HOLD,
                on_render_hold as RenderHoldFn as *const c_void,
            ))?;
            check(ghostty_terminal_set(
                raw.as_ptr(),
                OPT_COLOR_SCHEME,
                on_color_scheme as ColorSchemeFn as *const c_void,
            ))?;
        }
        Ok(terminal)
    }

    /// Give the terminal bytes a program wrote. Never fails: malformed input is ignored
    /// by the library. Replies and prompt marks the bytes cause are kept for
    /// [`Terminal::take_replies`] and [`Terminal::take_prompt_events`].
    pub fn feed(&mut self, bytes: &[u8]) {
        self.shapes.scan(bytes);
        // SAFETY: a live handle and a slice's pointer and length. The callbacks run
        // inside this call and write to `*self.effects`; no reference to it exists here
        // (`effects` is only ever dereferenced in the `take_` methods, which cannot run
        // during this call because both take `&mut self`).
        unsafe { ghostty_terminal_vt_write(self.raw.as_ptr(), bytes.as_ptr(), bytes.len()) }
    }

    /// Bytes the terminal wants written to the program (answers to queries such as the
    /// cursor position report), in order. Empties the queue.
    pub fn take_replies(&mut self) -> Vec<u8> {
        // SAFETY: the box lives until `Drop`, and `&mut self` means no write is running,
        // so no callback holds a reference to it.
        std::mem::take(unsafe { &mut self.effects.as_mut().replies })
    }

    /// The shell's prompt marks (OSC 133) seen since the last call, in order.
    pub fn take_prompt_events(&mut self) -> Vec<PromptEvent> {
        // SAFETY: as in `take_replies`.
        std::mem::take(unsafe { &mut self.effects.as_mut().prompts })
    }

    /// The bells and desktop notifications (OSC 9, OSC 777) seen since the last call, in
    /// order; at most the last 16.
    pub fn take_attention(&mut self) -> Vec<Attention> {
        // SAFETY: as in `take_replies`.
        std::mem::take(unsafe { &mut self.effects.as_mut().attention })
    }

    /// Change the size. The primary screen reflows wrapped lines. The cell size in pixels
    /// is what the terminal reports to programs that ask (images, size reports).
    pub fn resize(
        &mut self,
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    ) -> Result<(), Error> {
        // SAFETY: a live handle; the other arguments are plain numbers the library
        // validates (zero is refused with GHOSTTY_INVALID_VALUE).
        check(unsafe {
            ghostty_terminal_resize(self.raw.as_ptr(), cols, rows, cell_width_px, cell_height_px)
        })
    }

    /// Read one value by key. `T` must be the type the header documents for `key`; every
    /// caller below names both.
    fn get<T: Copy>(&self, key: c_int, initial: T) -> T {
        let mut value = initial;
        // SAFETY: a live handle and a pointer to an initialised local of the documented
        // type for `key`. On an error the library writes nothing and `initial` is
        // returned.
        unsafe {
            ghostty_terminal_get(self.raw.as_ptr(), key, ptr::from_mut(&mut value).cast());
        }
        value
    }

    fn get_string(&self, key: c_int) -> String {
        let mut value = RawString {
            ptr: ptr::null(),
            len: 0,
        };
        // SAFETY: as in `get`, for a key documented as `GhosttyString *`. The string is
        // "valid until the next mutating terminal call" and is copied at once, with no
        // call in between.
        unsafe {
            let result =
                ghostty_terminal_get(self.raw.as_ptr(), key, ptr::from_mut(&mut value).cast());
            if result == SUCCESS {
                copy_string(value)
            } else {
                String::new()
            }
        }
    }

    /// Columns and rows.
    pub fn size(&self) -> (u16, u16) {
        (self.get(DATA_COLS, 0u16), self.get(DATA_ROWS, 0u16))
    }

    pub fn cursor(&self) -> Cursor {
        Cursor {
            x: self.get(DATA_CURSOR_X, 0u16),
            y: self.get(DATA_CURSOR_Y, 0u16),
            visible: self.get(DATA_CURSOR_VISIBLE, true),
            pending_wrap: self.get(DATA_CURSOR_PENDING_WRAP, false),
        }
    }

    pub fn screen(&self) -> Screen {
        let screen: c_int = self.get(DATA_ACTIVE_SCREEN, 0);
        if screen == 1 {
            Screen::Alternate
        } else {
            Screen::Primary
        }
    }

    /// The title the program set (OSC 0 or 2); empty if none.
    pub fn title(&self) -> String {
        self.get_string(DATA_TITLE)
    }

    /// The working directory the shell reported (OSC 7); empty if none.
    pub fn pwd(&self) -> String {
        self.get_string(DATA_PWD)
    }

    /// Rows that have scrolled off the top and are kept.
    pub fn scrollback_rows(&self) -> usize {
        self.get(DATA_SCROLLBACK_ROWS, 0usize)
    }

    fn grid_ref(&self, at: Point) -> Option<RawGridRef> {
        let point = RawPoint {
            tag: match at.space {
                Space::Active => POINT_TAG_ACTIVE,
                Space::Viewport => POINT_TAG_VIEWPORT,
                Space::Screen => POINT_TAG_SCREEN,
                Space::History => POINT_TAG_HISTORY,
            },
            value: RawPointValue {
                coordinate: RawCoordinate { x: at.x, y: at.y },
            },
        };
        let mut grid_ref = RawGridRef {
            node: ptr::null_mut(),
            x: 0,
            y: 0,
        };
        // SAFETY: a live handle, a point passed by value and a valid out pointer. A point
        // outside the grid gives GHOSTTY_INVALID_VALUE, not undefined behaviour.
        let result = unsafe { ghostty_terminal_grid_ref(self.raw.as_ptr(), point, &mut grid_ref) };
        (result == SUCCESS).then_some(grid_ref)
    }

    /// The cell at `at`, or `None` outside the grid. Not for drawing whole frames (the
    /// library says so of grid references): the renderer will read rows in bulk from the
    /// render state.
    pub fn cell(&self, at: Point) -> Option<Cell> {
        let grid_ref = self.grid_ref(at)?;
        let mut cell = 0u64;
        let mut wide: c_int = 0;
        let mut semantic: c_int = 0;
        let mut hyperlink = false;
        let mut style = RawStyle {
            fg: RawStyleColor {
                tag: 0,
                value: RawStyleColorValue { palette: 0 },
            },
            bg: RawStyleColor {
                tag: 0,
                value: RawStyleColorValue { palette: 0 },
            },
            underline_color: RawStyleColor {
                tag: 0,
                value: RawStyleColorValue { palette: 0 },
            },
            flags: 0,
            reserved: 0,
        };
        let mut codepoints = [0u32; 16];
        let mut more: Vec<u32> = Vec::new();
        let mut count = 0usize;
        // SAFETY: `grid_ref` was just made from this terminal and `&self` rules out a
        // mutating call until this block is over, so it is valid throughout. Each out
        // pointer is to an initialised local of the type the header gives for the key
        // (`GhosttyCellWide` and `GhosttyCellSemanticContent` are C ints, the hyperlink
        // flag a bool, a cell a uint64_t). The grapheme buffer is passed with its true
        // length; on GHOSTTY_OUT_OF_SPACE `count` is the length needed (grid_ref.h) and
        // the call is repeated with a buffer of that length.
        unsafe {
            if ghostty_grid_ref_cell(&grid_ref, &mut cell) != SUCCESS {
                return None;
            }
            ghostty_cell_get(cell, CELL_DATA_WIDE, ptr::from_mut(&mut wide).cast());
            ghostty_cell_get(
                cell,
                CELL_DATA_SEMANTIC_CONTENT,
                ptr::from_mut(&mut semantic).cast(),
            );
            ghostty_cell_get(
                cell,
                CELL_DATA_HAS_HYPERLINK,
                ptr::from_mut(&mut hyperlink).cast(),
            );
            ghostty_grid_ref_style(&grid_ref, &mut style);
            let result = ghostty_grid_ref_graphemes(
                &grid_ref,
                codepoints.as_mut_ptr(),
                codepoints.len(),
                &mut count,
            );
            if result == OUT_OF_SPACE {
                more = vec![0u32; count];
                let again = ghostty_grid_ref_graphemes(
                    &grid_ref,
                    more.as_mut_ptr(),
                    more.len(),
                    &mut count,
                );
                if again != SUCCESS {
                    count = 0;
                }
            } else if result != SUCCESS {
                count = 0;
            }
        }
        let codepoints: &[u32] = if more.is_empty() {
            &codepoints[..count.min(codepoints.len())]
        } else {
            &more[..count.min(more.len())]
        };
        Some(Cell {
            text: codepoints
                .iter()
                .filter_map(|&c| char::from_u32(c))
                .collect(),
            width: match wide {
                1 => Width::Wide,
                2 => Width::SpacerTail,
                3 => Width::SpacerHead,
                _ => Width::Narrow,
            },
            style: style_from(style),
            semantic: match semantic {
                1 => Semantic::Input,
                2 => Semantic::Prompt,
                _ => Semantic::Output,
            },
            hyperlink,
        })
    }

    /// The address of the hyperlink (OSC 8) the cell at `at` belongs to.
    pub fn hyperlink(&self, at: Point) -> Option<String> {
        let grid_ref = self.grid_ref(at)?;
        let mut buf = vec![0u8; 256];
        let mut count = 0usize;
        // SAFETY: a grid reference valid as in `cell`; the buffer is passed with its true
        // length, and grown to the reported length on GHOSTTY_OUT_OF_SPACE.
        let result = unsafe {
            let mut result =
                ghostty_grid_ref_hyperlink_uri(&grid_ref, buf.as_mut_ptr(), buf.len(), &mut count);
            if result == OUT_OF_SPACE {
                buf = vec![0u8; count];
                result = ghostty_grid_ref_hyperlink_uri(
                    &grid_ref,
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut count,
                );
            }
            result
        };
        if result != SUCCESS || count == 0 {
            return None;
        }
        buf.truncate(count);
        Some(String::from_utf8_lossy(&buf).into_owned())
    }

    /// What is known of row `y` in `space` besides its cells, or `None` outside the grid.
    pub fn row(&self, space: Space, y: u32) -> Option<Row> {
        let grid_ref = self.grid_ref(Point { space, x: 0, y })?;
        let mut row = 0u64;
        let mut wrap = false;
        let mut wrap_continuation = false;
        let mut prompt: c_int = 0;
        // SAFETY: a grid reference valid as in `cell`; out pointers to initialised locals
        // of the documented types (bool, bool, `GhosttyRowSemanticPrompt` as a C int).
        unsafe {
            if ghostty_grid_ref_row(&grid_ref, &mut row) != SUCCESS {
                return None;
            }
            ghostty_row_get(row, ROW_DATA_WRAP, ptr::from_mut(&mut wrap).cast());
            ghostty_row_get(
                row,
                ROW_DATA_WRAP_CONTINUATION,
                ptr::from_mut(&mut wrap_continuation).cast(),
            );
            ghostty_row_get(
                row,
                ROW_DATA_SEMANTIC_PROMPT,
                ptr::from_mut(&mut prompt).cast(),
            );
        }
        Some(Row {
            wrap,
            wrap_continuation,
            prompt: match prompt {
                1 => RowPrompt::Prompt,
                2 => RowPrompt::Continuation,
                _ => RowPrompt::None,
            },
        })
    }

    /// The text of row `y` in `space`, without trailing blanks. Blank cells inside the
    /// row read as spaces.
    pub fn row_text(&self, space: Space, y: u32) -> String {
        let (cols, _) = self.size();
        let mut text = String::new();
        for x in 0..cols {
            match self.cell(Point { space, x, y }) {
                Some(cell) if cell.width == Width::SpacerTail => {}
                Some(cell) if cell.text.is_empty() => text.push(' '),
                Some(cell) => text.push_str(&cell.text),
                None => break,
            }
        }
        text.truncate(text.trim_end_matches(' ').len());
        text
    }

    /// Which viewport rows changed since the last call, and forget it. A renderer calls
    /// this once per frame and draws those rows only.
    pub fn take_dirty(&mut self) -> Dirty {
        let mut dirty = Dirty::default();
        let mut state: c_int = 0;
        let mut rows = self.rows.as_ptr();
        let mut y = 0u16;
        // SAFETY: live handles of this terminal. `ghostty_render_state_update` reads the
        // terminal, which `&mut self` keeps still. The dirty state comes back as a C int.
        // For GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR the out pointer is to the iterator
        // handle, which the library fills in place (render.h; the same call as in the
        // library's `c-vt-render` example); the handle is not replaced. The iterator is
        // used only before the next update, here. `clean` marks what was read as drawn.
        unsafe {
            if ghostty_render_state_update(self.render.as_ptr(), self.raw.as_ptr()) != SUCCESS {
                // Out of memory: report everything as changed and leave the state dirty.
                dirty.full = true;
                return dirty;
            }
            ghostty_render_state_get(
                self.render.as_ptr(),
                RENDER_DATA_DIRTY,
                ptr::from_mut(&mut state).cast(),
            );
            let got = ghostty_render_state_get(
                self.render.as_ptr(),
                RENDER_DATA_ROW_ITERATOR,
                ptr::from_mut(&mut rows).cast(),
            );
            debug_assert_eq!(rows, self.rows.as_ptr());
            if got == SUCCESS {
                while ghostty_render_state_row_iterator_next_dirty(rows, &mut y) {
                    dirty.rows.push(y);
                }
            }
            ghostty_render_state_clean(self.render.as_ptr());
        }
        dirty.full = state == RENDER_DIRTY_FULL;
        dirty
    }

    /// The cursor's shape as the program last asked for it (DECSCUSR) and whether it
    /// blinks, as of the last [`Terminal::take_dirty`], which brings the render state these
    /// come from up to date. Before the first one it is the library's default, a block.
    pub fn cursor_style(&self) -> (crate::snapshot::CursorShape, bool) {
        use crate::snapshot::CursorShape;
        const RENDER_DATA_CURSOR_VISUAL_STYLE: c_int = 10; // GhosttyCursorStyle
        const RENDER_DATA_CURSOR_BLINKING: c_int = 12; // bool
        let mut style: c_int = 1;
        let mut blinking = false;
        // SAFETY: a live render-state handle and pointers to initialised locals of the types
        // render.h documents for the two keys (`GhosttyCursorStyle`, a C enum read as an int
        // and matched below, and `bool`). On an error the library writes nothing and the
        // defaults stay. Reading the render state does not touch the terminal.
        unsafe {
            ghostty_render_state_get(
                self.render.as_ptr(),
                RENDER_DATA_CURSOR_VISUAL_STYLE,
                ptr::from_mut(&mut style).cast(),
            );
            ghostty_render_state_get(
                self.render.as_ptr(),
                RENDER_DATA_CURSOR_BLINKING,
                ptr::from_mut(&mut blinking).cast(),
            );
        }
        let shape = match style {
            0 => CursorShape::Bar,
            2 => CursorShape::Underline,
            3 => CursorShape::HollowBlock,
            _ => CursorShape::Block,
        };
        (shape, blinking)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: the three handles were made in `new` and are freed exactly once, here;
        // the iterator and render state before the terminal they read from. The box is
        // the one leaked in `new`; the terminal that held its address as userdata is
        // freed first, so no callback can run after it is gone.
        unsafe {
            ghostty_render_state_row_iterator_free(self.rows.as_ptr());
            ghostty_render_state_free(self.render.as_ptr());
            ghostty_terminal_free(self.raw.as_ptr());
            drop(Box::from_raw(self.effects.as_ptr()));
        }
    }
}

fn color_from(color: RawStyleColor) -> Color {
    match color.tag {
        // SAFETY: the tag says which arm of the union the library wrote (style.h); both
        // arms are plain bytes, so any bit pattern is a valid value of either.
        STYLE_COLOR_PALETTE => Color::Palette(unsafe { color.value.palette }),
        STYLE_COLOR_RGB => {
            // SAFETY: as above.
            let rgb = unsafe { color.value.rgb };
            Color::Rgb(rgb.r, rgb.g, rgb.b)
        }
        _ => Color::Default,
    }
}

fn style_from(style: RawStyle) -> Style {
    let flag = |bit: u16| style.flags & (1 << bit) != 0;
    Style {
        fg: color_from(style.fg),
        bg: color_from(style.bg),
        underline_color: color_from(style.underline_color),
        bold: flag(0),
        italic: flag(1),
        faint: flag(2),
        blink: flag(3),
        inverse: flag(4),
        invisible: flag(5),
        strikethrough: flag(6),
        overline: flag(7),
        // GHOSTTY_STYLE_UNDERLINE: three bits from bit 8, a GhosttySgrUnderline.
        underline: match (style.flags >> 8) & 0x7 {
            1 => Underline::Single,
            2 => Underline::Double,
            3 => Underline::Curly,
            4 => Underline::Dotted,
            5 => Underline::Dashed,
            _ => Underline::None,
        },
    }
}

// ---- The child's side of a pty ------------------------------------------------------------

/// Make the program `command` will run the leader of a new session whose controlling
/// terminal is its standard input. Without this a shell has no job control and the
/// kernel has no foreground process group to send a window-size change to.
#[cfg(unix)]
pub(crate) fn lead_session_on_stdin(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;

    // SAFETY: the closure runs in the forked child, after the standard streams are in
    // place and before `exec`. It may only do what is async-signal-safe: it makes two
    // system calls, `setsid` and `ioctl(TIOCSCTTY)`, through rustix wrappers that neither
    // allocate nor lock, and turns an errno into an `io::Error` without allocating. It
    // captures nothing.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            rustix::process::ioctl_tiocsctty(rustix::stdio::stdin())?;
            Ok(())
        });
    }
}

/// Make the program `command` will run the leader of a new session with no controlling
/// terminal. A program started so cannot open `/dev/tty`: ssh or git asking for a passphrase
/// there fails at once instead of waiting on the terminal edom was started from, and a
/// `C-c` typed in that terminal does not reach it. For the core's children without a pty
/// (`docs/design/decisions/process.md`, PROC-0006).
#[cfg(unix)]
pub fn detach_from_terminal(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;

    // SAFETY: the closure runs in the forked child, after the standard streams are in
    // place and before `exec`. It may only do what is async-signal-safe: it makes one
    // system call, `setsid`, through a rustix wrapper that neither allocates nor locks, and
    // turns an errno into an `io::Error` without allocating. It captures nothing. `setsid`
    // fails only for a process group leader, which a freshly forked child is not.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        });
    }
}

/// Mark every descriptor of this process from 3 up close-on-exec, so that a program it
/// starts next inherits only what the spawn gives it (its standard streams). Everything
/// edom opens is close-on-exec already (std, rustix and the opens here ask for it); what
/// this is for is a descriptor the process inherited open from whatever started it (a CI
/// runner's, a shell's `exec 3<file`), which every child would otherwise inherit in turn,
/// the sandboxed runtimes among them (spec/security/broker.md#R89). The descriptors are
/// listed from `/dev/fd`; one closed meanwhile is passed over.
#[cfg(unix)]
pub fn close_inherited_on_exec() -> std::io::Result<()> {
    use rustix::io::{fcntl_getfd, fcntl_setfd, FdFlags};
    use std::os::fd::BorrowedFd;

    let mut open = Vec::new();
    for entry in std::fs::read_dir("/dev/fd")? {
        let entry = entry?;
        if let Some(fd) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<i32>().ok())
        {
            if fd > 2 {
                open.push(fd);
            }
        }
    }
    // The listing's own descriptor is closed by now: its fcntl fails with EBADF.
    for fd in open {
        // SAFETY: `fd` is a descriptor number this process had open a moment ago, borrowed
        // for two fcntl calls and not kept. Neither call reads or writes through it, nor
        // closes it: if it was closed meanwhile they fail with EBADF, which is passed over,
        // and if its number was reused they mark that descriptor close-on-exec, as every
        // descriptor edom opens is.
        let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
        let Ok(flags) = fcntl_getfd(borrowed) else {
            continue;
        };
        if !flags.contains(FdFlags::CLOEXEC) {
            match fcntl_setfd(borrowed, flags | FdFlags::CLOEXEC) {
                Ok(()) | Err(rustix::io::Errno::BADF) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}

// ---- Additions for the session: limits, modes, frames, encoders, text --------------------
//
// The same rules as above hold for every block below: live handles owned by the value the
// method is called on, out parameters that point to initialised locals of the documented
// type, borrowed library data copied before returning.

const OPT_RENDER_HOLD: c_int = 42; // GhosttyTerminalRenderHoldFn
const OPT_COLOR_SCHEME: c_int = 8; // GhosttyTerminalColorSchemeFn
const OPT_COLOR_FOREGROUND: c_int = 12; // GhosttyColorRgb*
const OPT_COLOR_BACKGROUND: c_int = 13; // GhosttyColorRgb*
const OPT_COLOR_CURSOR: c_int = 14; // GhosttyColorRgb*
const OPT_COLOR_PALETTE: c_int = 15; // GhosttyColorRgb[256]*
/// `GHOSTTY_COLOR_SCHEME_DARK` (device.h); light is 0.
const COLOR_SCHEME_DARK: c_int = 1;
const OPT_SCROLLBACK_MAX_BYTES: c_int = 28; // size_t*
const OPT_SCROLLBACK_MAX_LINES: c_int = 29; // size_t*
const OPT_CONTINUATION_MAX_BYTES: c_int = 32; // size_t*
const OPT_TERMINFO_NAME: c_int = 38; // GhosttyString*

const DATA_MODE: c_int = 37; // GhosttyTerminalModeConfig*, in and out
const DATA_MEMORY_USAGE: c_int = 42; // GhosttyTerminalMemoryUsage*, sized

const RENDER_DATA_COLS: c_int = 1; // uint16_t
const RENDER_DATA_COLOR_BACKGROUND: c_int = 5; // GhosttyColorRgb
const RENDER_DATA_COLOR_FOREGROUND: c_int = 6; // GhosttyColorRgb
const RENDER_DATA_CURSOR_VISUAL_STYLE: c_int = 10; // GhosttyCursorStyle
const RENDER_DATA_CURSOR_VISIBLE: c_int = 11; // bool
const RENDER_DATA_CURSOR_BLINKING: c_int = 12; // bool
const RENDER_DATA_CURSOR_VIEWPORT_HAS_VALUE: c_int = 14; // bool
const RENDER_DATA_CURSOR_VIEWPORT_X: c_int = 15; // uint16_t
const RENDER_DATA_CURSOR_VIEWPORT_Y: c_int = 16; // uint16_t
const RENDER_DATA_CURSOR_VIEWPORT_WIDE_TAIL: c_int = 17; // bool

const RENDER_ROW_DATA_DIRTY: c_int = 1; // bool
const RENDER_ROW_DATA_RAW: c_int = 2; // GhosttyRow (uint64_t)
const RENDER_ROW_DATA_CELLS: c_int = 3; // GhosttyRenderStateRowCells, filled in place
const RENDER_ROW_DATA_ID: c_int = 7; // GhosttyRenderStateRowId

const ROW_CELLS_DATA_RAW: c_int = 1; // GhosttyCell (uint64_t)
const ROW_CELLS_DATA_STYLE: c_int = 2; // GhosttyStyle
const ROW_CELLS_DATA_GRAPHEMES_BUF: c_int = 4; // GhosttyCodepointBuffer
const ROW_CELLS_DATA_BG_COLOR: c_int = 5; // GhosttyColorRgb, or GHOSTTY_NO_VALUE
const ROW_CELLS_DATA_FG_COLOR: c_int = 6; // GhosttyColorRgb, or GHOSTTY_NO_VALUE
const ROW_CELLS_DATA_HAS_STYLING: c_int = 8; // bool

const ROW_DATA_HYPERLINK: c_int = 5; // bool: the row has a hyperlink somewhere

const KEY_ENCODER_OPT_MACOS_OPTION_AS_ALT: c_int = 7; // GhosttyOptionAsAlt
const OPTION_AS_ALT_TRUE: c_int = 1;
const KEY_ACTION_PRESS: c_int = 1;

#[repr(C)]
struct KeyEncoderImpl {
    _opaque: [u8; 0],
}
#[repr(C)]
struct KeyEventImpl {
    _opaque: [u8; 0],
}
#[repr(C)]
struct RowCellsImpl {
    _opaque: [u8; 0],
}
#[repr(C)]
struct FormatterImpl {
    _opaque: [u8; 0],
}
#[repr(C)]
struct SnapshotDecoderImpl {
    _opaque: [u8; 0],
}

/// `GhosttyTerminalModeConfig`: "a frozen layout".
#[repr(C)]
#[derive(Clone, Copy)]
struct RawModeConfig {
    mode: u16,
    value: bool,
}

/// `GhosttyRenderStateRowId`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawRowId {
    bits: [u64; 2],
}

/// `GhosttyCodepointBuffer`.
#[repr(C)]
struct RawCodepointBuffer {
    ptr: *mut u32,
    cap: usize,
    len: usize,
}

/// `GhosttyTerminalMemoryUsage`, a sized struct: `size` is set before the call.
#[repr(C)]
#[derive(Default)]
struct RawMemoryUsage {
    size: usize,
    compression_supported: bool,
    primary_pages: u64,
    primary_virtual_bytes: u64,
    primary_resident_bytes: u64,
    primary_compressed_pages: u64,
    primary_compressed_bytes: u64,
    primary_image_bytes: u64,
    alternate_pages: u64,
    alternate_virtual_bytes: u64,
    alternate_resident_bytes: u64,
    alternate_compressed_pages: u64,
    alternate_compressed_bytes: u64,
    alternate_image_bytes: u64,
}

const _: () = assert!(size_of::<RawModeConfig>() == 4 && size_of::<RawRowId>() == 16);

type RenderHoldFn = unsafe extern "C" fn(*mut TerminalImpl, *mut c_void, bool);

extern "C" {
    fn ghostty_render_state_row_iterator_next(iterator: *mut RowIteratorImpl) -> bool;
    fn ghostty_render_state_row_get(
        iterator: *mut RowIteratorImpl,
        data: c_int,
        out: *mut c_void,
    ) -> RawResult;
    fn ghostty_render_state_row_cells_new(
        allocator: *const c_void,
        out_cells: *mut *mut RowCellsImpl,
    ) -> RawResult;
    fn ghostty_render_state_row_cells_next(cells: *mut RowCellsImpl) -> bool;
    fn ghostty_render_state_row_cells_get(
        cells: *mut RowCellsImpl,
        data: c_int,
        out: *mut c_void,
    ) -> RawResult;
    fn ghostty_render_state_row_cells_free(cells: *mut RowCellsImpl);

    fn ghostty_key_encoder_new(
        allocator: *const c_void,
        encoder: *mut *mut KeyEncoderImpl,
    ) -> RawResult;
    fn ghostty_key_encoder_free(encoder: *mut KeyEncoderImpl);
    fn ghostty_key_encoder_set(
        encoder: *mut KeyEncoderImpl,
        option: c_int,
        value: *const c_void,
    ) -> RawResult;
    fn ghostty_key_encoder_set_from_terminal(
        encoder: *mut KeyEncoderImpl,
        terminal: *mut TerminalImpl,
    ) -> RawResult;
    fn ghostty_key_encoder_encode(
        encoder: *mut KeyEncoderImpl,
        event: *mut KeyEventImpl,
        buf: *mut u8,
        buf_len: usize,
        out_written: *mut usize,
    ) -> RawResult;
    fn ghostty_key_event_new(allocator: *const c_void, event: *mut *mut KeyEventImpl) -> RawResult;
    fn ghostty_key_event_free(event: *mut KeyEventImpl);
    fn ghostty_key_event_set_action(event: *mut KeyEventImpl, action: c_int) -> RawResult;
    fn ghostty_key_event_set_key(event: *mut KeyEventImpl, key: c_int) -> RawResult;
    fn ghostty_key_event_set_mods(event: *mut KeyEventImpl, mods: u16) -> RawResult;
    fn ghostty_key_event_set_consumed_mods(event: *mut KeyEventImpl, mods: u16) -> RawResult;
    fn ghostty_key_event_set_utf8(event: *mut KeyEventImpl, utf8: RawString) -> RawResult;
    fn ghostty_key_event_set_unshifted_codepoint(
        event: *mut KeyEventImpl,
        codepoint: u32,
    ) -> RawResult;

    fn ghostty_paste_encode(
        data: *mut c_char,
        data_len: usize,
        bracketed: bool,
        buf: *mut u8,
        buf_len: usize,
        out_written: *mut usize,
    ) -> RawResult;
    fn ghostty_focus_encode(
        event: c_int,
        buf: *mut u8,
        buf_len: usize,
        out_written: *mut usize,
    ) -> RawResult;

    fn ghostty_formatter_terminal_new(
        allocator: *const c_void,
        formatter: *mut *mut FormatterImpl,
        terminal: *mut TerminalImpl,
    ) -> RawResult;
    fn ghostty_formatter_format_alloc(
        formatter: *mut FormatterImpl,
        allocator: *const c_void,
        out_ptr: *mut *mut u8,
        out_len: *mut usize,
    ) -> RawResult;
    fn ghostty_formatter_free(formatter: *mut FormatterImpl);

    fn ghostty_snapshot_encode_alloc(
        terminal: *mut TerminalImpl,
        allocator: *const c_void,
        out_ptr: *mut *mut u8,
        out_len: *mut usize,
    ) -> RawResult;
    fn ghostty_snapshot_decoder_new_buf(
        allocator: *const c_void,
        decoder: *mut *mut SnapshotDecoderImpl,
        ptr: *const u8,
        len: usize,
    ) -> RawResult;
    fn ghostty_snapshot_decoder_decode(
        decoder: *mut SnapshotDecoderImpl,
        terminal: *mut *mut TerminalImpl,
    ) -> RawResult;
    fn ghostty_snapshot_decoder_free(decoder: *mut SnapshotDecoderImpl);
    fn ghostty_free(allocator: *const c_void, ptr: *mut u8, len: usize);
}

type ColorSchemeFn = unsafe extern "C" fn(*mut TerminalImpl, *mut c_void, *mut c_int) -> bool;

/// `GhosttyTerminalColorSchemeFn`: a program asked whether the terminal is light or dark.
unsafe extern "C" fn on_color_scheme(
    _terminal: *mut TerminalImpl,
    userdata: *mut c_void,
    out: *mut c_int,
) -> bool {
    if userdata.is_null() || out.is_null() {
        return false;
    }
    // SAFETY: userdata as in `on_write_pty`, called back only inside
    // `ghostty_terminal_vt_write`; `out` points to the library's `GhosttyColorScheme`, a C
    // enum, valid for the call.
    unsafe {
        let dark = (*userdata.cast::<Effects>()).dark;
        *out = if dark { COLOR_SCHEME_DARK } else { 0 };
    }
    true
}

/// `GhosttyTerminalRenderHoldFn`: the program began or ended synchronized output.
unsafe extern "C" fn on_render_hold(
    _terminal: *mut TerminalImpl,
    userdata: *mut c_void,
    held: bool,
) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: userdata as in `on_write_pty`: the terminal's own `Effects`, called back only
    // inside `ghostty_terminal_vt_write` or `ghostty_terminal_resize`, both of which run
    // under `&mut self` with no reference to the box alive.
    unsafe {
        (*userdata.cast::<Effects>()).held = held;
    }
}

/// The identity of a row across looks at the terminal (`GhosttyRenderStateRowId`). Two
/// rows are the same row when their ids are equal; nothing else about the value means
/// anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RowId(pub [u64; 2]);

/// One row of a [`Frame`].
#[derive(Debug, Clone)]
pub struct FrameRow {
    /// The row's identity, for following it as it scrolls.
    pub id: RowId,
    /// Its content, if it changed (or every row was asked for).
    pub row: Option<crate::GridRow>,
}

/// What one look at the terminal found: every row of the viewport, top to bottom.
#[derive(Debug, Clone, Default)]
pub struct Frame {
    /// Everything changed (a resize, a screen switch, a colour change).
    pub full: bool,
    pub cols: u16,
    pub rows: Vec<FrameRow>,
    pub cursor: crate::GridCursor,
    pub foreground: crate::GridRgb,
    pub background: crate::GridRgb,
}

fn blank_style() -> RawStyle {
    let none = RawStyleColor {
        tag: 0,
        value: RawStyleColorValue { palette: 0 },
    };
    RawStyle {
        fg: none,
        bg: none,
        underline_color: none,
        flags: 0,
        reserved: 0,
    }
}

impl Terminal {
    /// Bound the scrollback: at most `lines` rows (an estimate the library rounds up to
    /// whole pages) and at most `bytes` of memory, whichever comes first.
    pub fn set_scrollback_limit(&mut self, lines: usize, bytes: usize) -> Result<(), Error> {
        // SAFETY: a live handle; both options take a pointer to a size_t that is read
        // during the call (terminal.h).
        unsafe {
            check(ghostty_terminal_set(
                self.raw.as_ptr(),
                OPT_SCROLLBACK_MAX_LINES,
                ptr::from_ref(&lines).cast(),
            ))?;
            check(ghostty_terminal_set(
                self.raw.as_ptr(),
                OPT_SCROLLBACK_MAX_BYTES,
                ptr::from_ref(&bytes).cast(),
            ))
        }
    }

    /// The terminfo name the terminal reports to an XTGETTCAP query (`xterm-256color`).
    pub fn set_terminfo_name(&mut self, name: &str) -> Result<(), Error> {
        let string = RawString {
            ptr: name.as_ptr(),
            len: name.len(),
        };
        // SAFETY: a live handle and a pointer to a `GhosttyString` naming `name`'s bytes,
        // which "is copied into the terminal" during the call.
        check(unsafe {
            ghostty_terminal_set(
                self.raw.as_ptr(),
                OPT_TERMINFO_NAME,
                ptr::from_ref(&string).cast(),
            )
        })
    }

    /// Set the default foreground, background and cursor colours and the palette, and
    /// whether a program asking for the colour scheme (`CSI ? 996 n`) is told dark.
    pub fn set_colors(&mut self, colors: &crate::Colors) -> Result<(), Error> {
        let raw = |c: crate::GridRgb| RawRgb {
            r: c.0,
            g: c.1,
            b: c.2,
        };
        let palette: [RawRgb; 256] = colors.palette().map(raw);
        let (fg, bg, cursor) = (
            raw(colors.foreground),
            raw(colors.background),
            raw(colors.cursor),
        );
        // SAFETY: a live handle. The three colour options take a pointer to a
        // `GhosttyColorRgb` and the palette option a pointer to exactly 256 of them
        // (terminal.h); `RawRgb` is that struct's `repr(C)` layout, and every pointer is to
        // a local that outlives the call, which copies the values. The effects box is not
        // borrowed anywhere while `&mut self` is held; the scheme flag is written directly.
        unsafe {
            (*self.effects.as_ptr()).dark = colors.dark();
            check(ghostty_terminal_set(
                self.raw.as_ptr(),
                OPT_COLOR_FOREGROUND,
                ptr::from_ref(&fg).cast(),
            ))?;
            check(ghostty_terminal_set(
                self.raw.as_ptr(),
                OPT_COLOR_BACKGROUND,
                ptr::from_ref(&bg).cast(),
            ))?;
            check(ghostty_terminal_set(
                self.raw.as_ptr(),
                OPT_COLOR_CURSOR,
                ptr::from_ref(&cursor).cast(),
            ))?;
            check(ghostty_terminal_set(
                self.raw.as_ptr(),
                OPT_COLOR_PALETTE,
                palette.as_ptr().cast(),
            ))
        }
    }

    /// Whether a mode is set: a DEC private mode (`?2004`) unless `ansi`.
    pub fn mode(&self, mode: u16, ansi: bool) -> bool {
        let mut config = RawModeConfig {
            mode: (mode & 0x7FFF) | (u16::from(ansi) << 15),
            value: false,
        };
        // SAFETY: a live handle; GHOSTTY_TERMINAL_DATA_MODE reads `mode` from and writes
        // `value` to the struct the pointer names, of the frozen layout declared above.
        let result = unsafe {
            ghostty_terminal_get(
                self.raw.as_ptr(),
                DATA_MODE,
                ptr::from_mut(&mut config).cast(),
            )
        };
        result == SUCCESS && config.value
    }

    /// Whether the program asked for synchronized output (mode 2026) and the frame it is
    /// drawing is not finished: what is on the screen should not be shown yet.
    pub fn render_held(&self) -> bool {
        // SAFETY: the box lives until `Drop` and `&self` rules out a write in progress, so
        // no callback is writing it.
        unsafe { self.effects.as_ref().held }
    }

    /// The memory the terminal's screens hold, in bytes (resident, both screens).
    pub fn memory_bytes(&self) -> u64 {
        let mut usage = RawMemoryUsage {
            size: size_of::<RawMemoryUsage>(),
            ..RawMemoryUsage::default()
        };
        // SAFETY: a live handle; a sized struct with `size` set to its own size, as the
        // header asks. On an error nothing is written and zeros are read.
        unsafe {
            ghostty_terminal_get(
                self.raw.as_ptr(),
                DATA_MEMORY_USAGE,
                ptr::from_mut(&mut usage).cast(),
            );
        }
        usage.primary_resident_bytes + usage.alternate_resident_bytes
    }

    /// The active screen as plain text, scrollback included, one line per row, trailing
    /// blanks of each line and blank lines at the end removed.
    pub fn plain_text(&self) -> String {
        let mut formatter: *mut FormatterImpl = ptr::null_mut();
        let mut out: *mut u8 = ptr::null_mut();
        let mut len = 0usize;
        // SAFETY: a live handle. The formatter borrows the terminal, which `&self` keeps
        // alive and unchanged until the formatter is freed at the end of this block. The
        // output was allocated by the library's default allocator (null) and is copied
        // and then freed with the same allocator and its length.
        unsafe {
            if ghostty_formatter_terminal_new(ptr::null(), &mut formatter, self.raw.as_ptr())
                != SUCCESS
                || formatter.is_null()
            {
                return String::new();
            }
            let result = ghostty_formatter_format_alloc(formatter, ptr::null(), &mut out, &mut len);
            let text = if result == SUCCESS && !out.is_null() {
                String::from_utf8_lossy(std::slice::from_raw_parts(out, len)).into_owned()
            } else {
                String::new()
            };
            if !out.is_null() {
                ghostty_free(ptr::null(), out, len);
            }
            ghostty_formatter_free(formatter);
            text
        }
    }

    /// Look at the viewport through the render state: every row's identity, and the
    /// content of the rows that changed since the last look (of every row with `all`).
    /// Marks what it reports as seen. This and [`Terminal::take_dirty`] share the render
    /// state: use one of them.
    pub fn frame(&mut self, all: bool) -> Frame {
        let mut frame = Frame::default();
        let mut state: c_int = 0;
        let mut rows = self.rows.as_ptr();
        let mut cells: *mut RowCellsImpl = ptr::null_mut();
        let mut with_links: Vec<usize> = Vec::new();
        // SAFETY: live handles of this terminal; `&mut self` keeps the terminal still from
        // the update to the end, so the row data the iterator and the cells handle lend
        // stays valid while it is copied. Every out pointer is an initialised local of the
        // type the header gives for its key (render.h): C ints for enums, bools, uint16_t,
        // uint64_t for raw rows and cells, the declared structs for ids, styles, colours
        // and the codepoint buffer, whose `cap` is its true length. The row iterator and
        // the cells handle are filled in place (as in `take_dirty`). The cells handle is
        // made and freed here.
        unsafe {
            if ghostty_render_state_update(self.render.as_ptr(), self.raw.as_ptr()) != SUCCESS {
                frame.full = true;
                return frame;
            }
            if ghostty_render_state_row_cells_new(ptr::null(), &mut cells) != SUCCESS
                || cells.is_null()
            {
                frame.full = true;
                return frame;
            }
            let render = self.render.as_ptr();
            let get = |key: c_int, out: *mut c_void| ghostty_render_state_get(render, key, out);
            get(RENDER_DATA_DIRTY, ptr::from_mut(&mut state).cast());
            frame.full = state == RENDER_DIRTY_FULL;
            get(RENDER_DATA_COLS, ptr::from_mut(&mut frame.cols).cast());
            let mut rgb = RawRgb { r: 0, g: 0, b: 0 };
            get(RENDER_DATA_COLOR_FOREGROUND, ptr::from_mut(&mut rgb).cast());
            frame.foreground = crate::GridRgb(rgb.r, rgb.g, rgb.b);
            get(RENDER_DATA_COLOR_BACKGROUND, ptr::from_mut(&mut rgb).cast());
            frame.background = crate::GridRgb(rgb.r, rgb.g, rgb.b);

            let mut style: c_int = 1;
            get(
                RENDER_DATA_CURSOR_VISUAL_STYLE,
                ptr::from_mut(&mut style).cast(),
            );
            let cursor = &mut frame.cursor;
            cursor.style_asked = self.shapes.asked();
            cursor.style = match style {
                0 => crate::CursorStyle::Bar,
                2 => crate::CursorStyle::Underline,
                3 => crate::CursorStyle::BlockHollow,
                _ => crate::CursorStyle::Block,
            };
            get(
                RENDER_DATA_CURSOR_VISIBLE,
                ptr::from_mut(&mut cursor.visible).cast(),
            );
            get(
                RENDER_DATA_CURSOR_BLINKING,
                ptr::from_mut(&mut cursor.blinking).cast(),
            );
            get(
                RENDER_DATA_CURSOR_VIEWPORT_HAS_VALUE,
                ptr::from_mut(&mut cursor.in_viewport).cast(),
            );
            if cursor.in_viewport {
                get(
                    RENDER_DATA_CURSOR_VIEWPORT_X,
                    ptr::from_mut(&mut cursor.x).cast(),
                );
                get(
                    RENDER_DATA_CURSOR_VIEWPORT_Y,
                    ptr::from_mut(&mut cursor.y).cast(),
                );
                get(
                    RENDER_DATA_CURSOR_VIEWPORT_WIDE_TAIL,
                    ptr::from_mut(&mut cursor.wide_tail).cast(),
                );
            }

            let got = get(RENDER_DATA_ROW_ITERATOR, ptr::from_mut(&mut rows).cast());
            debug_assert_eq!(rows, self.rows.as_ptr());
            while got == SUCCESS && ghostty_render_state_row_iterator_next(rows) {
                let mut id = RawRowId::default();
                let mut dirty = false;
                ghostty_render_state_row_get(
                    rows,
                    RENDER_ROW_DATA_ID,
                    ptr::from_mut(&mut id).cast(),
                );
                ghostty_render_state_row_get(
                    rows,
                    RENDER_ROW_DATA_DIRTY,
                    ptr::from_mut(&mut dirty).cast(),
                );
                let mut entry = FrameRow {
                    id: RowId(id.bits),
                    row: None,
                };
                if dirty || frame.full || all {
                    let (row, has_link) = read_row(rows, cells, frame.cols);
                    if has_link {
                        with_links.push(frame.rows.len());
                    }
                    entry.row = Some(row);
                }
                frame.rows.push(entry);
            }
            ghostty_render_state_row_cells_free(cells);
            ghostty_render_state_clean(self.render.as_ptr());
        }
        // The addresses of links, for the rows that have any, through grid references:
        // nothing has changed the terminal since the update.
        for index in with_links {
            let mut links: Vec<crate::Link> = Vec::new();
            let Some(row) = frame.rows[index].row.as_ref() else {
                continue;
            };
            for (x, cell) in row.cells.iter().enumerate() {
                if !cell.hyperlink {
                    continue;
                }
                let x = x as u16;
                let Some(uri) = self.hyperlink(Point {
                    space: Space::Viewport,
                    x,
                    y: index as u32,
                }) else {
                    continue;
                };
                match links.last_mut() {
                    Some(last) if last.end == x && last.uri == uri => last.end = x + 1,
                    _ => links.push(crate::Link {
                        start: x,
                        end: x + 1,
                        uri,
                    }),
                }
            }
            if let Some(row) = frame.rows[index].row.as_mut() {
                row.links = links;
            }
        }
        frame
    }
}

/// Copy the row the iterator is on, and say whether it has a hyperlink.
///
/// # Safety
/// `rows` is a row iterator positioned on a row of a render state that is not updated
/// before this returns, and `cells` a live row cells handle.
unsafe fn read_row(
    rows: *mut RowIteratorImpl,
    cells: *mut RowCellsImpl,
    cols: u16,
) -> (crate::GridRow, bool) {
    let mut row = crate::GridRow::default();
    let mut raw_row = 0u64;
    let mut prompt: c_int = 0;
    let mut has_link = false;
    let mut codepoints = [0u32; 16];
    // SAFETY: by this function's contract the iterator and the cells handle are live and
    // their data valid throughout. Out pointers are initialised locals of the documented
    // types; the codepoint buffer is passed with its true capacity and a larger one is
    // made when the library reports more codepoints than fit.
    unsafe {
        if ghostty_render_state_row_get(
            rows,
            RENDER_ROW_DATA_RAW,
            ptr::from_mut(&mut raw_row).cast(),
        ) == SUCCESS
        {
            ghostty_row_get(raw_row, ROW_DATA_WRAP, ptr::from_mut(&mut row.wrap).cast());
            ghostty_row_get(
                raw_row,
                ROW_DATA_SEMANTIC_PROMPT,
                ptr::from_mut(&mut prompt).cast(),
            );
            ghostty_row_get(
                raw_row,
                ROW_DATA_HYPERLINK,
                ptr::from_mut(&mut has_link).cast(),
            );
        }
        row.prompt = match prompt {
            1 => RowPrompt::Prompt,
            2 => RowPrompt::Continuation,
            _ => RowPrompt::None,
        };
        let mut filled = cells;
        if ghostty_render_state_row_get(
            rows,
            RENDER_ROW_DATA_CELLS,
            ptr::from_mut(&mut filled).cast(),
        ) != SUCCESS
        {
            return (row, false);
        }
        debug_assert_eq!(filled, cells);
        row.cells.reserve(usize::from(cols));
        row.text.reserve(usize::from(cols));
        let cell_get =
            |key: c_int, out: *mut c_void| ghostty_render_state_row_cells_get(cells, key, out);
        while ghostty_render_state_row_cells_next(cells) {
            let mut raw_cell = 0u64;
            let mut wide: c_int = 0;
            let mut semantic: c_int = 0;
            let mut link = false;
            let mut styled = false;
            cell_get(ROW_CELLS_DATA_RAW, ptr::from_mut(&mut raw_cell).cast());
            ghostty_cell_get(raw_cell, CELL_DATA_WIDE, ptr::from_mut(&mut wide).cast());
            ghostty_cell_get(
                raw_cell,
                CELL_DATA_SEMANTIC_CONTENT,
                ptr::from_mut(&mut semantic).cast(),
            );
            if has_link {
                ghostty_cell_get(
                    raw_cell,
                    CELL_DATA_HAS_HYPERLINK,
                    ptr::from_mut(&mut link).cast(),
                );
            }
            let mut cell = crate::GridCell {
                start: row.text.len() as u32,
                width: match wide {
                    1 => Width::Wide,
                    2 => Width::SpacerTail,
                    3 => Width::SpacerHead,
                    _ => Width::Narrow,
                },
                semantic: match semantic {
                    1 => Semantic::Input,
                    2 => Semantic::Prompt,
                    _ => Semantic::Output,
                },
                hyperlink: link,
                ..crate::GridCell::default()
            };
            cell_get(
                ROW_CELLS_DATA_HAS_STYLING,
                ptr::from_mut(&mut styled).cast(),
            );
            if styled {
                let mut raw_style = blank_style();
                if cell_get(ROW_CELLS_DATA_STYLE, ptr::from_mut(&mut raw_style).cast()) == SUCCESS {
                    cell.style = style_from(raw_style);
                }
                let mut fg = RawRgb { r: 0, g: 0, b: 0 };
                if cell_get(ROW_CELLS_DATA_FG_COLOR, ptr::from_mut(&mut fg).cast()) == SUCCESS {
                    cell.fg = Some(crate::GridRgb(fg.r, fg.g, fg.b));
                }
            }
            let mut bg = RawRgb { r: 0, g: 0, b: 0 };
            if cell_get(ROW_CELLS_DATA_BG_COLOR, ptr::from_mut(&mut bg).cast()) == SUCCESS {
                cell.bg = Some(crate::GridRgb(bg.r, bg.g, bg.b));
            }
            if cell.width != Width::SpacerTail {
                let mut buffer = RawCodepointBuffer {
                    ptr: codepoints.as_mut_ptr(),
                    cap: codepoints.len(),
                    len: 0,
                };
                let result = cell_get(
                    ROW_CELLS_DATA_GRAPHEMES_BUF,
                    ptr::from_mut(&mut buffer).cast(),
                );
                let mut more: Vec<u32> = Vec::new();
                if result == OUT_OF_SPACE && buffer.len > codepoints.len() {
                    more = vec![0u32; buffer.len];
                    buffer = RawCodepointBuffer {
                        ptr: more.as_mut_ptr(),
                        cap: more.len(),
                        len: 0,
                    };
                    if cell_get(
                        ROW_CELLS_DATA_GRAPHEMES_BUF,
                        ptr::from_mut(&mut buffer).cast(),
                    ) != SUCCESS
                    {
                        buffer.len = 0;
                    }
                } else if result != SUCCESS {
                    buffer.len = 0;
                }
                let written: &[u32] = if more.is_empty() {
                    &codepoints[..buffer.len.min(codepoints.len())]
                } else {
                    &more[..buffer.len.min(more.len())]
                };
                if written.is_empty() {
                    row.text.push(' ');
                } else {
                    row.text
                        .extend(written.iter().filter_map(|&c| char::from_u32(c)));
                    cell.len = (row.text.len() - cell.start as usize) as u16;
                }
            }
            row.cells.push(cell);
        }
    }
    (row, has_link)
}

/// A key press for [`KeyEncoder::encode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyInput {
    pub code: KeyCode,
    pub ctrl: bool,
    /// Meta: the Option key on macOS, sent as Alt.
    pub alt: bool,
    pub shift: bool,
    pub super_: bool,
}

impl KeyInput {
    /// `code` without modifiers.
    pub fn plain(code: KeyCode) -> KeyInput {
        KeyInput {
            code,
            ctrl: false,
            alt: false,
            shift: false,
            super_: false,
        }
    }
}

/// The keys an editor key chord can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    /// A character as typed, shift already applied (`A`, `!`).
    Char(char),
    Enter,
    Tab,
    Space,
    Escape,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    /// `F1` to `F12`.
    F(u8),
}

/// The physical key (`GhosttyKey`) that types `c` on a US layout, whether shift is needed
/// for it, and the character without shift.
fn us_key(c: char) -> (c_int, bool, char) {
    const DIGIT_0: c_int = 6;
    const KEY_A: c_int = 20;
    const SHIFTED_DIGITS: &str = ")!@#$%^&*(";
    const PUNCTUATION: [(char, char, c_int); 11] = [
        ('`', '~', 1),
        ('\\', '|', 2),
        ('[', '{', 3),
        (']', '}', 4),
        (',', '<', 5),
        ('=', '+', 16),
        ('-', '_', 46),
        ('.', '>', 47),
        ('\'', '"', 48),
        (';', ':', 49),
        ('/', '?', 50),
    ];
    match c {
        'a'..='z' => (KEY_A + (c as c_int - 'a' as c_int), false, c),
        'A'..='Z' => (
            KEY_A + (c as c_int - 'A' as c_int),
            true,
            c.to_ascii_lowercase(),
        ),
        '0'..='9' => (DIGIT_0 + (c as c_int - '0' as c_int), false, c),
        _ => {
            if let Some(n) = SHIFTED_DIGITS.find(c) {
                return (DIGIT_0 + n as c_int, true, char::from(b'0' + n as u8));
            }
            for (plain, shifted, key) in PUNCTUATION {
                if c == plain {
                    return (key, false, plain);
                }
                if c == shifted {
                    return (key, true, plain);
                }
            }
            (0, false, c)
        }
    }
}

/// Turns key presses into the bytes a program expects, by the modes the program set
/// (cursor key mode, the Kitty keyboard protocol and its flags, modifyOtherKeys, ...).
pub struct KeyEncoder {
    raw: NonNull<KeyEncoderImpl>,
    event: NonNull<KeyEventImpl>,
}

// SAFETY: an encoder and an event are heap objects of the library with no thread affinity
// and no reference to any terminal after `sync` returns (`set_from_terminal` copies the
// modes into the encoder's options). One owner at a time; not `Sync`.
unsafe impl Send for KeyEncoder {}

impl KeyEncoder {
    pub fn new() -> Result<KeyEncoder, Error> {
        let mut raw: *mut KeyEncoderImpl = ptr::null_mut();
        let mut event: *mut KeyEventImpl = ptr::null_mut();
        // SAFETY: null selects the default allocator; the out pointers are valid places
        // for handles. What was made is freed on failure (both free functions take NULL).
        unsafe {
            let made = check(ghostty_key_encoder_new(ptr::null(), &mut raw))
                .and_then(|()| check(ghostty_key_event_new(ptr::null(), &mut event)));
            match (made, NonNull::new(raw), NonNull::new(event)) {
                (Ok(()), Some(raw), Some(event)) => {
                    let encoder = KeyEncoder { raw, event };
                    encoder.alt_is_meta();
                    Ok(encoder)
                }
                (made, _, _) => {
                    ghostty_key_event_free(event);
                    ghostty_key_encoder_free(raw);
                    Err(made.err().unwrap_or(Error::OutOfMemory))
                }
            }
        }
    }

    /// The Option key is Meta in edom, so it is sent as Alt.
    fn alt_is_meta(&self) {
        let value: c_int = OPTION_AS_ALT_TRUE;
        // SAFETY: a live encoder; the option takes a pointer to a `GhosttyOptionAsAlt`,
        // a C int, read during the call.
        unsafe {
            ghostty_key_encoder_set(
                self.raw.as_ptr(),
                KEY_ENCODER_OPT_MACOS_OPTION_AS_ALT,
                ptr::from_ref(&value).cast(),
            );
        }
    }

    /// Take the key modes the program has set on `terminal`.
    pub fn sync(&mut self, terminal: &Terminal) {
        // SAFETY: live handles; the call reads the terminal's modes into the encoder and
        // keeps no reference to the terminal. `&Terminal` keeps it still during the call.
        unsafe {
            ghostty_key_encoder_set_from_terminal(self.raw.as_ptr(), terminal.raw.as_ptr());
        }
        // `set_from_terminal` resets option-as-alt.
        self.alt_is_meta();
    }

    /// The bytes for a press of `key`; empty for a key that sends nothing.
    pub fn encode(&mut self, key: &KeyInput) -> Vec<u8> {
        const MOD_SHIFT: u16 = 1;
        const MOD_CTRL: u16 = 1 << 1;
        const MOD_ALT: u16 = 1 << 2;
        const MOD_SUPER: u16 = 1 << 3;
        let (code, needs_shift, text, unshifted): (c_int, bool, Option<char>, Option<char>) =
            match key.code {
                KeyCode::Char(c) => {
                    let (code, shifted, plain) = us_key(c);
                    (code, shifted, Some(c), Some(plain))
                }
                KeyCode::Space => (63, false, Some(' '), Some(' ')),
                KeyCode::Enter => (58, false, None, None),
                KeyCode::Tab => (64, false, None, None),
                KeyCode::Escape => (120, false, None, None),
                KeyCode::Backspace => (53, false, None, None),
                KeyCode::Delete => (68, false, None, None),
                KeyCode::Left => (76, false, None, None),
                KeyCode::Right => (77, false, None, None),
                KeyCode::Up => (78, false, None, None),
                KeyCode::Down => (75, false, None, None),
                KeyCode::Home => (71, false, None, None),
                KeyCode::End => (69, false, None, None),
                KeyCode::PageUp => (74, false, None, None),
                KeyCode::PageDown => (73, false, None, None),
                KeyCode::F(n @ 1..=12) => (121 + c_int::from(n) - 1, false, None, None),
                KeyCode::F(_) => return Vec::new(),
            };
        let mut mods = 0u16;
        if key.shift || needs_shift {
            mods |= MOD_SHIFT;
        }
        if key.ctrl {
            mods |= MOD_CTRL;
        }
        if key.alt {
            mods |= MOD_ALT;
        }
        if key.super_ {
            mods |= MOD_SUPER;
        }
        // Shift that produced the character is used up by it.
        let consumed = if needs_shift && text.is_some() {
            MOD_SHIFT
        } else {
            0
        };
        let mut utf8 = [0u8; 4];
        let text = text.map_or("", |c| c.encode_utf8(&mut utf8));
        let mut out = vec![0u8; 64];
        let mut written = 0usize;
        // SAFETY: live handles. The event does not copy its text: `utf8` outlives the
        // encode calls below and the text is cleared before this block ends, so the event
        // never holds a dangling pointer. Enum values are plain C ints the header lists;
        // the output buffer is passed with its true length and grown to the reported
        // length on GHOSTTY_OUT_OF_SPACE.
        unsafe {
            let event = self.event.as_ptr();
            ghostty_key_event_set_action(event, KEY_ACTION_PRESS);
            ghostty_key_event_set_key(event, code);
            ghostty_key_event_set_mods(event, mods);
            ghostty_key_event_set_consumed_mods(event, consumed);
            ghostty_key_event_set_unshifted_codepoint(event, unshifted.map_or(0, u32::from));
            ghostty_key_event_set_utf8(
                event,
                RawString {
                    ptr: text.as_ptr(),
                    len: text.len(),
                },
            );
            let mut result = ghostty_key_encoder_encode(
                self.raw.as_ptr(),
                event,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            );
            if result == OUT_OF_SPACE {
                out = vec![0u8; written];
                result = ghostty_key_encoder_encode(
                    self.raw.as_ptr(),
                    event,
                    out.as_mut_ptr(),
                    out.len(),
                    &mut written,
                );
            }
            ghostty_key_event_set_utf8(
                event,
                RawString {
                    ptr: ptr::null(),
                    len: 0,
                },
            );
            if result != SUCCESS {
                written = 0;
            }
        }
        out.truncate(written);
        out
    }
}

impl Drop for KeyEncoder {
    fn drop(&mut self) {
        // SAFETY: both handles were made in `new` and are freed once, here.
        unsafe {
            ghostty_key_event_free(self.event.as_ptr());
            ghostty_key_encoder_free(self.raw.as_ptr());
        }
    }
}

/// Pasted text as the program should receive it: unsafe control bytes replaced, wrapped
/// in the bracketed-paste markers when the program asked for them (mode 2004), or with
/// newlines as carriage returns when it did not.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let mut data: Vec<u8> = text.as_bytes().to_vec();
    let mut out = vec![0u8; data.len() + 16];
    let mut written = 0usize;
    // SAFETY: `data` is a mutable buffer of `data.len()` bytes the function may rewrite in
    // place (paste.h); the output buffer is passed with its true length and grown to the
    // reported length on GHOSTTY_OUT_OF_SPACE (encoding the rewritten data again gives
    // the same result, as the header says).
    let result = unsafe {
        let mut result = ghostty_paste_encode(
            data.as_mut_ptr().cast(),
            data.len(),
            bracketed,
            out.as_mut_ptr(),
            out.len(),
            &mut written,
        );
        if result == OUT_OF_SPACE {
            out = vec![0u8; written];
            result = ghostty_paste_encode(
                data.as_mut_ptr().cast(),
                data.len(),
                bracketed,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            );
        }
        result
    };
    if result != SUCCESS {
        written = 0;
    }
    out.truncate(written);
    out
}

/// The report of a focus change (`CSI I`, `CSI O`), for a program that asked for them
/// (mode 1004).
pub fn encode_focus(gained: bool) -> Vec<u8> {
    let mut out = [0u8; 16];
    let mut written = 0usize;
    // SAFETY: an event value the header lists and a buffer passed with its true length.
    let result = unsafe {
        ghostty_focus_encode(
            if gained { 0 } else { 1 },
            out.as_mut_ptr(),
            out.len(),
            &mut written,
        )
    };
    if result == SUCCESS {
        out[..written.min(out.len())].to_vec()
    } else {
        Vec::new()
    }
}

/// Sizes of the `repr(C)` types the session uses, by the C name, for the layout check.
#[doc(hidden)]
pub fn declared_session_sizes() -> Vec<(&'static str, usize)> {
    vec![
        ("GhosttyTerminalModeConfig", size_of::<RawModeConfig>()),
        ("GhosttyRenderStateRowId", size_of::<RawRowId>()),
        ("GhosttyCodepointBuffer", size_of::<RawCodepointBuffer>()),
        ("GhosttyTerminalMemoryUsage", size_of::<RawMemoryUsage>()),
    ]
}

// ---- The account's login shell ---------------------------------------------------------------

/// `struct passwd` of macOS (`<pwd.h>`), as far as `pw_shell`; only read, never made here.
#[cfg(target_os = "macos")]
#[repr(C)]
struct RawPasswd {
    pw_name: *mut c_char,
    pw_passwd: *mut c_char,
    pw_uid: u32,
    pw_gid: u32,
    pw_change: i64,
    pw_class: *mut c_char,
    pw_gecos: *mut c_char,
    pw_dir: *mut c_char,
    pw_shell: *mut c_char,
    pw_expire: i64,
}

#[cfg(target_os = "macos")]
extern "C" {
    fn getuid() -> u32;
    fn getpwuid_r(
        uid: u32,
        pwd: *mut RawPasswd,
        buf: *mut c_char,
        buflen: usize,
        result: *mut *mut RawPasswd,
    ) -> c_int;
}

/// The login shell of the account the process runs as, from the user database: what a
/// new terminal runs when nothing else is set. `$SHELL` is not used, since a development
/// environment (a nix shell) may have changed it.
#[cfg(target_os = "macos")]
pub fn login_shell() -> Option<String> {
    let mut buf = vec![0 as c_char; 4096];
    let mut entry = std::mem::MaybeUninit::<RawPasswd>::uninit();
    let mut found: *mut RawPasswd = ptr::null_mut();
    // SAFETY: getuid cannot fail. getpwuid_r writes the entry into `entry` and its strings
    // into `buf`, of the length given, and sets `found` to `entry` or to NULL; nothing is
    // read unless it returned 0 with `found` set, and the shell's string, which lies in
    // `buf`, is copied before `buf` is dropped.
    unsafe {
        let status = getpwuid_r(
            getuid(),
            entry.as_mut_ptr(),
            buf.as_mut_ptr(),
            buf.len(),
            &mut found,
        );
        if status != 0 || found.is_null() || (*found).pw_shell.is_null() {
            return None;
        }
        let shell = std::ffi::CStr::from_ptr((*found).pw_shell)
            .to_string_lossy()
            .into_owned();
        (!shell.is_empty()).then_some(shell)
    }
}

/// Elsewhere: this user's entry in `/etc/passwd`, its seventh field. Users from a
/// directory service (LDAP, sssd) are not in that file: `None` for them.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn login_shell() -> Option<String> {
    let uid = rustix::process::getuid().as_raw().to_string();
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        (fields.len() >= 7 && fields[2] == uid && !fields[6].is_empty())
            .then(|| fields[6].to_owned())
    })
}

#[cfg(not(unix))]
pub fn login_shell() -> Option<String> {
    None
}

// ---- Names of users and groups, and local time, for directory listings -----------------------

/// `struct group` of macOS (`<grp.h>`); only read, never made here.
#[cfg(target_os = "macos")]
#[repr(C)]
struct RawGroup {
    gr_name: *mut c_char,
    gr_passwd: *mut c_char,
    gr_gid: u32,
    gr_mem: *mut *mut c_char,
}

/// `struct tm` of macOS (`<time.h>`).
#[cfg(target_os = "macos")]
#[repr(C)]
struct RawTm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: std::ffi::c_long,
    tm_zone: *mut c_char,
}

#[cfg(target_os = "macos")]
extern "C" {
    fn getgrgid_r(
        gid: u32,
        grp: *mut RawGroup,
        buf: *mut c_char,
        buflen: usize,
        result: *mut *mut RawGroup,
    ) -> c_int;
    fn tzset();
    fn localtime_r(clock: *const i64, result: *mut RawTm) -> *mut RawTm;
}

/// `ERANGE` of macOS: the buffer given to `getpwuid_r` or `getgrgid_r` was too small.
#[cfg(target_os = "macos")]
const ERANGE: c_int = 34;
/// The largest buffer a user or group entry is looked up with.
#[cfg(target_os = "macos")]
const ENTRY_BUFFER_MAX: usize = 1 << 20;

/// A time of day on a date, in the local time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    /// 1 to 12.
    pub month: u8,
    /// 1 to 31.
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

/// The name of user `uid` in the user database, as `ls -l` shows it; `None` if it has no
/// entry.
#[cfg(target_os = "macos")]
pub fn user_name(uid: u32) -> Option<String> {
    let mut len = 4096;
    loop {
        let mut buf = vec![0 as c_char; len];
        let mut entry = std::mem::MaybeUninit::<RawPasswd>::uninit();
        let mut found: *mut RawPasswd = ptr::null_mut();
        // SAFETY: as in `login_shell`: getpwuid_r writes the entry into `entry` and its
        // strings into `buf`, of the length given, and sets `found` to `entry` or to NULL;
        // nothing is read unless it returned 0 with `found` set, and the name, which lies
        // in `buf`, is copied before `buf` is dropped.
        let status = unsafe {
            getpwuid_r(
                uid,
                entry.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut found,
            )
        };
        if status == ERANGE && len < ENTRY_BUFFER_MAX {
            len *= 2;
            continue;
        }
        if status != 0 || found.is_null() {
            return None;
        }
        // SAFETY: `found` points to `entry`, filled in by the successful call above; its
        // name is NULL or a NUL-terminated string in `buf`, which is still alive.
        return unsafe {
            let name = (*found).pw_name;
            (!name.is_null()).then(|| CStr::from_ptr(name).to_string_lossy().into_owned())
        };
    }
}

#[cfg(not(target_os = "macos"))]
pub fn user_name(_uid: u32) -> Option<String> {
    None
}

/// The name of group `gid` in the group database, as `ls -l` shows it; `None` if it has
/// no entry.
#[cfg(target_os = "macos")]
pub fn group_name(gid: u32) -> Option<String> {
    let mut len = 4096;
    loop {
        let mut buf = vec![0 as c_char; len];
        let mut entry = std::mem::MaybeUninit::<RawGroup>::uninit();
        let mut found: *mut RawGroup = ptr::null_mut();
        // SAFETY: getgrgid_r writes the entry into `entry` and its strings and member list
        // into `buf`, of the length given, and sets `found` to `entry` or to NULL. A group
        // with many members can need a larger buffer, which it says with ERANGE; then the
        // call is made again with a buffer twice as large, up to a limit.
        let status = unsafe {
            getgrgid_r(
                gid,
                entry.as_mut_ptr(),
                buf.as_mut_ptr(),
                buf.len(),
                &mut found,
            )
        };
        if status == ERANGE && len < ENTRY_BUFFER_MAX {
            len *= 2;
            continue;
        }
        if status != 0 || found.is_null() {
            return None;
        }
        // SAFETY: `found` points to `entry`, filled in by the successful call above; its
        // name is NULL or a NUL-terminated string in `buf`, which is still alive.
        return unsafe {
            let name = (*found).gr_name;
            (!name.is_null()).then(|| CStr::from_ptr(name).to_string_lossy().into_owned())
        };
    }
}

#[cfg(not(target_os = "macos"))]
pub fn group_name(_gid: u32) -> Option<String> {
    None
}

/// `secs` seconds after the Unix epoch in the local time zone (`TZ`, or the system's),
/// as `ls -l` shows a modification time; `None` if the C library cannot convert it.
#[cfg(target_os = "macos")]
pub fn local_time(secs: i64) -> Option<LocalTime> {
    let mut tm = std::mem::MaybeUninit::<RawTm>::uninit();
    // SAFETY: tzset only reads `TZ` and the zone files into the library's own state.
    // localtime_r reads the time from a valid pointer to an i64 (`time_t` on macOS) and
    // writes the broken-down time into `tm`, returning a pointer to it, or NULL on failure,
    // in which case `tm` is not read.
    let tm = unsafe {
        tzset();
        if localtime_r(&secs, tm.as_mut_ptr()).is_null() {
            return None;
        }
        tm.assume_init()
    };
    Some(LocalTime {
        year: tm.tm_year.checked_add(1900)?,
        month: u8::try_from(tm.tm_mon + 1).ok()?,
        day: u8::try_from(tm.tm_mday).ok()?,
        hour: u8::try_from(tm.tm_hour).ok()?,
        minute: u8::try_from(tm.tm_min).ok()?,
    })
}

#[cfg(not(target_os = "macos"))]
pub fn local_time(_secs: i64) -> Option<LocalTime> {
    None
}

// ---- The name of a process, for the program in a terminal's foreground ----------------------

/// `PROC_PIDPATHINFO_MAXSIZE` of `<libproc.h>`: the longest path `proc_pidpath` writes.
#[cfg(target_os = "macos")]
const PROC_PIDPATH_MAX: usize = 4096;
/// The buffer `proc_name` is given: `2 * MAXCOMLEN` and the NUL, rounded up.
#[cfg(target_os = "macos")]
const PROC_NAME_MAX: usize = 64;

#[cfg(target_os = "macos")]
extern "C" {
    // `<libproc.h>`, in libSystem.
    fn proc_name(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
    fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
}

/// The name of process `pid` as the kernel keeps it (what `ps -c` shows: the file it
/// executed, at most 32 bytes), and the last part of the path of its executable, if it
/// runs and may be looked at. A program renamed with `exec -a` keeps the name of its file.
#[cfg(target_os = "macos")]
pub fn process_names(pid: u32) -> Option<(String, Option<String>)> {
    let pid = c_int::try_from(pid).ok().filter(|pid| *pid > 0)?;
    let mut name = [0u8; PROC_NAME_MAX];
    // SAFETY: proc_name writes at most `buffersize` bytes into the buffer, which is that
    // long, and returns how many it wrote (0 or less on failure, when nothing is read).
    let written = unsafe { proc_name(pid, name.as_mut_ptr().cast(), PROC_NAME_MAX as u32) };
    let written = usize::try_from(written).ok().filter(|n| *n > 0)?;
    let name = &name[..written.min(PROC_NAME_MAX)];
    let name = name.split(|b| *b == 0).next().unwrap_or(name);
    let name = String::from_utf8_lossy(name).into_owned();
    let mut path = vec![0u8; PROC_PIDPATH_MAX];
    // SAFETY: as above: proc_pidpath writes at most `buffersize` bytes of the path into the
    // buffer, which is that long, and returns the length written, or 0 or less on failure.
    let written = unsafe { proc_pidpath(pid, path.as_mut_ptr().cast(), PROC_PIDPATH_MAX as u32) };
    let file = usize::try_from(written)
        .ok()
        .filter(|n| *n > 0)
        .and_then(|n| {
            let path = &path[..n.min(PROC_PIDPATH_MAX)];
            let path = path.split(|b| *b == 0).next().unwrap_or(path);
            let path = String::from_utf8_lossy(path).into_owned();
            path.rsplit('/').next().map(str::to_owned)
        })
        .filter(|file| !file.is_empty());
    Some((name, file))
}

/// Linux: the kernel's name (`/proc/PID/comm`) and the executable's file name.
#[cfg(target_os = "linux")]
pub fn process_names(pid: u32) -> Option<(String, Option<String>)> {
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let name = name.trim_end_matches('\n').to_owned();
    let file = std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
        .filter(|file| !file.is_empty());
    Some((name, file))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn process_names(_pid: u32) -> Option<(String, Option<String>)> {
    None
}

#[cfg(all(unix, not(target_os = "linux")))]
extern "C" {
    // `<unistd.h>`, in libSystem: the effective user and group of the process at the
    // other end of a connected Unix socket, as they were when it connected.
    fn getpeereid(socket: c_int, uid: *mut u32, gid: *mut u32) -> c_int;
}

#[cfg(target_os = "macos")]
extern "C" {
    // `<sys/socket.h>`, in libSystem.
    fn getsockopt(
        socket: c_int,
        level: c_int,
        name: c_int,
        value: *mut std::ffi::c_void,
        len: *mut u32,
    ) -> c_int;
}

/// The process id of the process at the other end of `stream`, as it was when it connected
/// (`LOCAL_PEERPID`): the Lisp host takes its connection only from the runtime it started
/// (spec/security/broker.md#R52).
#[cfg(target_os = "macos")]
pub fn peer_pid(stream: &std::os::unix::net::UnixStream) -> std::io::Result<u32> {
    use std::os::fd::AsRawFd;
    // `<sys/un.h>`: the level of local (Unix) sockets' options, and the peer's pid.
    const SOL_LOCAL: c_int = 0;
    const LOCAL_PEERPID: c_int = 0x002;
    let mut pid: i32 = -1;
    let mut len = std::mem::size_of::<i32>() as u32;
    // SAFETY: the descriptor is the stream's, open for the length of the call (borrowed
    // through `&stream`); `value` points at an initialised `i32` (`pid_t` is 32-bit on
    // macOS) whose size `len` states, and `len` at an initialised `socklen_t` (`u32`). On
    // failure nothing is read from them.
    let result = unsafe {
        getsockopt(
            stream.as_raw_fd(),
            SOL_LOCAL,
            LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut len,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    u32::try_from(pid).map_err(|_| std::io::Error::other("no peer process id"))
}

/// The process id of the process at the other end of `stream` (`SO_PEERCRED`).
#[cfg(target_os = "linux")]
pub fn peer_pid(stream: &std::os::unix::net::UnixStream) -> std::io::Result<u32> {
    let pid = rustix::net::sockopt::socket_peercred(stream)?.pid;
    Ok(pid.as_raw_nonzero().get().unsigned_abs())
}

/// Not known on other systems: the caller's check fails closed.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub fn peer_pid(_stream: &std::os::unix::net::UnixStream) -> std::io::Result<u32> {
    Err(std::io::Error::other(
        "the peer's process id is not known here",
    ))
}

/// The user id of the process at the other end of `stream` (`SO_PEERCRED`, through
/// rustix): the daemon of terminal sessions talks only to its own user (TERM-0029).
/// glibc has no `getpeereid`.
#[cfg(target_os = "linux")]
pub fn peer_uid(stream: &std::os::unix::net::UnixStream) -> std::io::Result<u32> {
    Ok(rustix::net::sockopt::socket_peercred(stream)?.uid.as_raw())
}

/// The user id of the process at the other end of `stream` (`getpeereid`): the daemon of
/// terminal sessions talks only to its own user (TERM-0029).
#[cfg(all(unix, not(target_os = "linux")))]
pub fn peer_uid(stream: &std::os::unix::net::UnixStream) -> std::io::Result<u32> {
    use std::os::fd::AsRawFd;
    let (mut uid, mut gid) = (u32::MAX, u32::MAX);
    // SAFETY: the descriptor is the stream's, open for the length of the call (borrowed
    // through `&stream`); both out pointers are to initialised locals of the C types
    // (`uid_t` and `gid_t` are 32-bit unsigned on macOS and Linux). On failure nothing is
    // read from them.
    let result = unsafe { getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    if result == 0 {
        Ok(uid)
    } else {
        Err(std::io::Error::last_os_error())
    }
}

// ---- Quit signals, for the app's orderly quit (spec/shell/app#R107) ------------------------

/// A signal that asks edom to quit: each is turned into a quit without questions that
/// still auto-saves and saves the session ([`on_quit_signals`]).
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuitSignal {
    /// `SIGHUP`: the terminal edom was started from was closed.
    Hangup,
    /// `SIGINT`: Control-C in that terminal.
    Interrupt,
    /// `SIGTERM`: `kill`, launchd, a log out's last resort.
    Terminate,
}

#[cfg(unix)]
impl QuitSignal {
    /// The exit status a run that quit for it ends with: 130 (128 + 2) for `SIGINT`, as a
    /// shell reports a program it interrupted, 0 for the others (R107).
    pub fn exit_status(self) -> u8 {
        match self {
            QuitSignal::Interrupt => 130,
            QuitSignal::Hangup | QuitSignal::Terminate => 0,
        }
    }

    fn number(self) -> c_int {
        match self {
            QuitSignal::Hangup => SIGHUP,
            QuitSignal::Interrupt => SIGINT,
            QuitSignal::Terminate => SIGTERM,
        }
    }

    fn from_number(number: u8) -> Option<QuitSignal> {
        [
            QuitSignal::Hangup,
            QuitSignal::Interrupt,
            QuitSignal::Terminate,
        ]
        .into_iter()
        .find(|signal| signal.number() == c_int::from(number))
    }
}

// `<signal.h>`: the same numbers on macOS and Linux.
#[cfg(unix)]
const SIGHUP: c_int = 1;
#[cfg(unix)]
const SIGINT: c_int = 2;
#[cfg(unix)]
const SIGTERM: c_int = 15;
/// `SIG_ERR`, `(void (*)(int))-1`.
#[cfg(unix)]
const SIG_ERR: usize = usize::MAX;

#[cfg(unix)]
extern "C" {
    // `<signal.h>`: `signal` installs a handler with BSD semantics on macOS and glibc (it
    // stays installed, and interrupted calls restart).
    fn signal(signum: c_int, handler: usize) -> usize;
    // `<unistd.h>`.
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
}

#[cfg(target_os = "macos")]
extern "C" {
    // `<sys/errno.h>`: the calling thread's `errno`.
    fn __error() -> *mut c_int;
}

#[cfg(target_os = "linux")]
extern "C" {
    fn __errno_location() -> *mut c_int;
}

/// The write end of the pipe the handler wakes the listener through, or -1 before
/// [`on_quit_signals`]. Read by the handler, so an atomic (async-signal-safe).
#[cfg(unix)]
static SIGNAL_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[cfg(target_os = "macos")]
fn errno_location() -> *mut c_int {
    // SAFETY: `__error` takes nothing and returns the calling thread's errno slot, which
    // lives as long as the thread.
    unsafe { __error() }
}

#[cfg(target_os = "linux")]
fn errno_location() -> *mut c_int {
    // SAFETY: as `__error` on macOS: the calling thread's errno slot.
    unsafe { __errno_location() }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn errno_location() -> *mut c_int {
    std::ptr::null_mut()
}

/// The handler: it only writes the signal's number to the pipe, which is non-blocking (a
/// full pipe drops the byte: a quit is on its way already), and keeps `errno` as it found
/// it. Nothing else is async-signal-safe enough to do here (R107).
#[cfg(unix)]
extern "C" fn on_quit_signal(signum: c_int) {
    let errno = errno_location();
    // SAFETY: `errno` is this thread's errno slot (or null, then not touched); reading and
    // writing it back is what a handler must do around a call that may set it.
    let saved = (!errno.is_null()).then(|| unsafe { *errno });
    let fd = SIGNAL_PIPE.load(std::sync::atomic::Ordering::Relaxed);
    if fd >= 0 {
        let byte = u8::try_from(signum).unwrap_or(0);
        // SAFETY: `write` is async-signal-safe; `fd` is the pipe's write end, which is
        // never closed once stored, and the buffer is one initialised byte on this stack.
        let _ = unsafe { write(fd, (&raw const byte).cast(), 1) };
    }
    if let Some(saved) = saved {
        // SAFETY: as above: the same thread's errno slot.
        unsafe { *errno = saved };
    }
}

/// Install handlers for `SIGHUP`, `SIGINT` and `SIGTERM` that ask for edom's quit rather
/// than end the process (spec/shell/app#R107). The handler only writes to a pipe; a thread
/// of its own (`edom-signals`) reads it and calls `quit` for each signal, where waking
/// the event loop is safe. A second signal calls `quit` again; it is the caller's to let it
/// not cut the quit short. Once per process: a second call is an error.
#[cfg(unix)]
pub fn on_quit_signals(quit: impl Fn(QuitSignal) + Send + 'static) -> std::io::Result<()> {
    use std::io::Read as _;
    use std::os::fd::IntoRawFd as _;
    static INSTALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if INSTALLED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return Err(std::io::Error::other(
            "the quit signals are handled already",
        ));
    }
    let (mut reader, writer) = std::os::unix::net::UnixStream::pair()?;
    writer.set_nonblocking(true)?;
    std::thread::Builder::new()
        .name("edom-signals".to_owned())
        .spawn(move || {
            let mut byte = [0u8; 1];
            loop {
                match reader.read(&mut byte) {
                    Ok(0) => return,
                    Ok(_) => {
                        if let Some(signal) = QuitSignal::from_number(byte[0]) {
                            quit(signal);
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            }
        })?;
    // Kept open for the life of the process: the handler may write at any time.
    SIGNAL_PIPE.store(writer.into_raw_fd(), std::sync::atomic::Ordering::SeqCst);
    for quit_signal in [
        QuitSignal::Hangup,
        QuitSignal::Interrupt,
        QuitSignal::Terminate,
    ] {
        let handler = on_quit_signal as extern "C" fn(c_int) as usize;
        // SAFETY: `signal` installs `on_quit_signal`, an `extern "C" fn(int)` that lives
        // for the program, for a signal number that names a catchable signal; it does only
        // async-signal-safe things (above). The previous disposition returned is not
        // dereferenced.
        let previous = unsafe { signal(quit_signal.number(), handler) };
        if previous == SIG_ERR {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod signal_tests {
    use super::*;

    // spec: shell/app#R107
    #[test]
    fn a_quit_signal_wakes_the_listener_and_does_not_end_the_process() {
        let (tx, rx) = std::sync::mpsc::channel();
        on_quit_signals(move |signal| {
            let _ = tx.send(signal);
        })
        .unwrap();
        assert!(on_quit_signals(|_| {}).is_err(), "once per process");
        let me = std::process::id().to_string();
        for (flag, want) in [
            ("-HUP", QuitSignal::Hangup),
            ("-TERM", QuitSignal::Terminate),
            ("-INT", QuitSignal::Interrupt),
        ] {
            let status = std::process::Command::new("kill")
                .args([flag, &me])
                .status()
                .unwrap();
            assert!(status.success());
            let got = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            assert_eq!(got, want);
        }
        // Still here, and SIGINT's status is a shell's.
        assert_eq!(QuitSignal::Interrupt.exit_status(), 130);
        assert_eq!(QuitSignal::Terminate.exit_status(), 0);
    }
}

// ---- Extended attributes, kept by a save and by a copy (spec/core/files.md#R88) ----------

#[cfg(target_os = "macos")]
extern "C" {
    // `<sys/xattr.h>`, in libSystem.
    fn listxattr(path: *const c_char, namebuf: *mut c_char, size: usize, options: c_int) -> isize;
    fn getxattr(
        path: *const c_char,
        name: *const c_char,
        value: *mut c_void,
        size: usize,
        position: u32,
        options: c_int,
    ) -> isize;
    fn setxattr(
        path: *const c_char,
        name: *const c_char,
        value: *const c_void,
        size: usize,
        position: u32,
        options: c_int,
    ) -> c_int;
}

/// `XATTR_NOFOLLOW`: a link at the path is the file, not what it points to.
#[cfg(target_os = "macos")]
const XATTR_NOFOLLOW: c_int = 0x0001;

/// The largest attribute copied: Finder's tags and comments, the text encoding and the
/// quarantine are small; a resource fork larger than this is left.
#[cfg(target_os = "macos")]
const XATTR_VALUE_MAX: usize = 1 << 20;

#[cfg(target_os = "macos")]
fn c_path(path: &std::path::Path) -> std::io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::other("a path with a NUL byte"))
}

/// The names of the extended attributes of the file at `path` (a link itself, not what
/// it points to).
#[cfg(target_os = "macos")]
pub fn extended_attribute_names(path: &std::path::Path) -> std::io::Result<Vec<String>> {
    let path = c_path(path)?;
    // SAFETY: with a null buffer and size 0, listxattr only returns the size the names
    // need; `path` is a NUL-terminated string alive for the call.
    let need = unsafe { listxattr(path.as_ptr(), ptr::null_mut(), 0, XATTR_NOFOLLOW) };
    let need = usize::try_from(need).map_err(|_| std::io::Error::last_os_error())?;
    if need == 0 {
        return Ok(Vec::new());
    }
    let mut names = vec![0 as c_char; need];
    // SAFETY: listxattr writes at most `names.len()` bytes into `names`, which is that
    // long, and returns how many it wrote (or -1, when nothing is read).
    let got = unsafe {
        listxattr(
            path.as_ptr(),
            names.as_mut_ptr(),
            names.len(),
            XATTR_NOFOLLOW,
        )
    };
    let got = usize::try_from(got).map_err(|_| std::io::Error::last_os_error())?;
    let bytes: Vec<u8> = names[..got.min(names.len())]
        .iter()
        .map(|c| *c as u8)
        .collect();
    Ok(bytes
        .split(|b| *b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect())
}

/// Copy every extended attribute of `from` onto `to` (Finder tags, the text encoding, the
/// quarantine), as `cp -p` and Emacs's backup by copying keep them. Each one that cannot be
/// read or set is left; how many were copied.
#[cfg(target_os = "macos")]
pub fn copy_extended_attributes(
    from: &std::path::Path,
    to: &std::path::Path,
) -> std::io::Result<usize> {
    let names = extended_attribute_names(from)?;
    let (from_c, to_c) = (c_path(from)?, c_path(to)?);
    let mut copied = 0;
    for name in names {
        let Ok(name_c) = std::ffi::CString::new(name) else {
            continue;
        };
        // SAFETY: a size query, as in `extended_attribute_names`: nothing is written.
        let size = unsafe {
            getxattr(
                from_c.as_ptr(),
                name_c.as_ptr(),
                ptr::null_mut(),
                0,
                0,
                XATTR_NOFOLLOW,
            )
        };
        let Ok(size) = usize::try_from(size) else {
            continue;
        };
        if size > XATTR_VALUE_MAX {
            continue;
        }
        let mut value = vec![0u8; size];
        // SAFETY: getxattr writes at most `value.len()` bytes into `value`, which is that
        // long, and returns how many (or -1).
        let got = unsafe {
            getxattr(
                from_c.as_ptr(),
                name_c.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                XATTR_NOFOLLOW,
            )
        };
        let Ok(got) = usize::try_from(got) else {
            continue;
        };
        // SAFETY: setxattr reads `got` bytes of `value`, which holds at least that many
        // initialised bytes; both strings are NUL-terminated and alive for the call.
        let set = unsafe {
            setxattr(
                to_c.as_ptr(),
                name_c.as_ptr(),
                value.as_ptr().cast(),
                got.min(value.len()),
                0,
                XATTR_NOFOLLOW,
            )
        };
        if set == 0 {
            copied += 1;
        }
    }
    Ok(copied)
}

#[cfg(not(target_os = "macos"))]
pub fn extended_attribute_names(_path: &std::path::Path) -> std::io::Result<Vec<String>> {
    Ok(Vec::new())
}

#[cfg(not(target_os = "macos"))]
pub fn copy_extended_attributes(
    _from: &std::path::Path,
    _to: &std::path::Path,
) -> std::io::Result<usize> {
    Ok(0)
}

// ---- A clock that counts sleep, for timers (spec/lisp/control-library.md#R129) ----------

#[cfg(target_os = "macos")]
extern "C" {
    // `<time.h>`, in libSystem.
    fn clock_gettime_nsec_np(clock: c_int) -> u64;
}

/// `_CLOCK_MONOTONIC` of macOS: never goes back, and counts the time the Mac sleeps (as
/// `mach_continuous_time`), unlike `CLOCK_UPTIME_RAW`, which `std::time::Instant` reads.
#[cfg(target_os = "macos")]
const CLOCK_MONOTONIC: c_int = 6;

/// Nanoseconds on a clock that never goes back and goes on while the machine sleeps;
/// `None` where there is none here.
#[cfg(target_os = "macos")]
pub fn continuous_clock_ns() -> Option<u64> {
    // SAFETY: clock_gettime_nsec_np takes a clock id and returns nanoseconds, 0 on an
    // error; it touches no memory of ours.
    let ns = unsafe { clock_gettime_nsec_np(CLOCK_MONOTONIC) };
    (ns != 0).then_some(ns)
}

#[cfg(not(target_os = "macos"))]
pub fn continuous_clock_ns() -> Option<u64> {
    None
}
