//! The core <-> Lisp contract. `docs/reference/protocol.md` is the source of truth, and the
//! catalogue (`api/catalogue/*.sexp`, decision 0183) for the queries and the operations of a
//! batch, whose types `message/gen.rs` holds, generated; this crate implements version
//! [`PROTOCOL_VERSION`] of it for Rust.

pub mod api_info;
pub mod frame;
pub mod key;
pub mod log;
pub mod message;
pub mod sexp;

pub use api_info::api_info;
pub use frame::{read_frame, write_frame, FrameError, MAX_FRAME_LEN};
pub use key::{
    Key, KeyChord, KeyParseError, KeySeq, Modifiers, NamedKey, KEY_SEQ_MAX, KEY_SEQ_TOO_LONG,
};
pub use message::{
    error_kind, AdviceKind, BufferId, ChangeKind, CoreToLisp, DecodeError, Effect, ElementMatch,
    HookRun, Invoke, InvokeId, LispToCore, NodeId, NodeRef, NodeSpec, Op, ProcessId, ProcessStream,
    Query, RequestId, SourceLoc, TreeEdit, TxnSource, TxnSummary, Value, WireError, AFTER_CHANGE,
    MIN_PROTOCOL_VERSION, PROTOCOL_VERSION,
};
pub use sexp::{ParseError, Sexp};
