//! The binding through which every request of an out-of-process runtime reaches the core
//! (docs/design/package-model.md §1.4 and §7 step 10, decision 0189).
//!
//! Each request, notification and query of the catalogue (`api/catalogue/*.sexp`) is served
//! by one or more request types of [`request`], generated from it: a request type's fields
//! are the arguments of the method of the core, or of [`crate::Ed`], that serves it, and
//! dispatching it calls that method, which decides it as the core decides every request of
//! the principal it is made for. [`OPERATIONS`] says which types serve each operation, and
//! why an operation has none (a file or a page the host's own workers fetch under the
//! broker's grants).
//!
//! A runtime's host makes a request type and hands it to [`crate::host::dispatch`] with the
//! editor, inside the principal and chain the request is made for. Only a holder of the
//! core's `Editor` can: a package may name the types, but never serve one.

#[rustfmt::skip]
mod gen;

pub use gen::OPERATIONS;

/// The request types, one per binding of the catalogue.
pub mod request {
    pub use super::gen::*;
}

use edom_core::{Editor, KeyOutcome, Value};

use crate::Ed;

mod sealed {
    /// How a request type is served: by the core's method its binding names. Sealed, so
    /// that only [`crate::host::dispatch`] serves one.
    pub trait Serve {
        /// What the method returns, the request's answer before it is put on the wire.
        type Reply;
        /// The catalogue's name of the operation it serves.
        const OPERATION: &'static str;
        fn serve(self, ed: &mut crate::Ed<'_>) -> Self::Reply;
    }
}

pub(crate) use sealed::Serve;

/// A request type of [`request`].
pub trait Request: Serve {}

impl<T: Serve> Request for T {}

/// The catalogue's name of the operation `R` serves.
pub fn operation<R: Request>() -> &'static str {
    R::OPERATION
}

/// An operation of the catalogue a runtime sends, and what serves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Served {
    pub operation: &'static str,
    /// `query`, `request` or `notification`.
    pub wire: &'static str,
    /// The `RequestKind` the core decides it as, or `none`.
    pub decide: &'static str,
    /// The request types that serve it.
    pub types: &'static [&'static str],
    /// Why no request type serves it.
    pub unserved: Option<&'static str>,
}

/// Serve `request` with `editor` lent as an `Ed`.
pub(crate) fn serve<R: Request>(editor: &mut Editor, request: R) -> R::Reply {
    request.serve(&mut Ed::new(editor))
}

/// `run-command` outside an invoke (protocol 6): a native command run for an init file
/// while the runtime loads it, with what it sets of the settings the init files' (decision
/// 0053), and the theme it loads the one that wins over the session's (decision 0035).
pub struct RunCommandWhileLoading<'r> {
    pub command: &'r str,
    pub prefix_arg: Option<i64>,
    pub args: Vec<Value>,
}

impl Serve for RunCommandWhileLoading<'_> {
    type Reply = KeyOutcome;
    const OPERATION: &'static str = "run-command";

    fn serve(self, ed: &mut Ed<'_>) -> KeyOutcome {
        let editor = ed.core_mut();
        let outcome = editor.while_loading_init(|ed| {
            ed.run_command_with_args(self.command, self.prefix_arg, self.args)
        });
        let ran = !matches!(
            outcome,
            KeyOutcome::Failed { .. } | KeyOutcome::Unbound(_) | KeyOutcome::Remote(_)
        );
        if ran && self.command == "load-theme" {
            editor.note_theme_from_init();
        }
        outcome
    }
}
