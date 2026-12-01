//! [`Ed`]: the editor as a package sees it.

mod buffer;
mod capability;
mod command;
mod file;
mod function;
// The methods that forward to the core, generated from the catalogue (api/catalogue/*.sexp,
// decision 0183): `cargo run -p edom-catalogue` writes ed/gen/.
#[rustfmt::skip]
mod gen;
mod hook;
mod keys;
mod mode;
mod package;
mod process;
mod prompt;
mod setting;
mod text;
mod web;
mod window;

// What the method files name: the core's types, and the facade's own where they differ.
#[allow(unused_imports)]
use edom_core::*;
#[allow(unused_imports)]
use std::any::Any;
#[allow(unused_imports)]
use std::path::{Path, PathBuf};
#[allow(unused_imports)]
use std::sync::mpsc::Sender;
#[allow(unused_imports)]
use std::sync::Arc;
#[allow(unused_imports)]
use std::time::Instant;

#[allow(unused_imports)]
use crate::package::{Hook, NativePackage, Provide};
#[allow(unused_imports)]
use crate::transient::Menu;
#[allow(unused_imports)]
use crate::{Command, Function, Mode, Prompt};
#[allow(unused_imports)]
use edom_core::package::UrlCandidate;
#[allow(unused_imports)]
use edom_core::remote::FileName;

/// The editor as a package sees it: every command handler, hook, service, prompt and mode a
/// package defines is called with one, and its methods are all a package may do (decision
/// 0090). `&mut Ed` may change the editor and `&Ed` only reads it, as `&mut Editor` and
/// `&Editor` do for the core.
///
/// The methods are grouped by concept, one `impl` block each, in this order: the package,
/// commands, settings, keys, hooks and services, modes, buffers, text, files and projects,
/// windows, prompts and messages, processes, the web, and capabilities (the broker's
/// access to files, the network, programs and secrets).
///
/// A package never makes an `Ed`; the core lends one. Front ends and tests, which hold the
/// [`Editor`] itself, lend one with [`crate::host`].
pub struct Ed<'a> {
    inner: Inner<'a>,
}

/// Which borrow of the editor an [`Ed`] holds. A shared one is made only to be lent as
/// `&Ed` (to a service or a mode's getter, which the core calls with `&Editor`), so no
/// `&mut Ed` of one exists and [`Ed::core_mut`] never meets it.
enum Inner<'a> {
    Mut(&'a mut Editor),
    Shared(&'a Editor),
}

impl<'a> Ed<'a> {
    /// The editor lent to a package's code that may change it.
    pub(crate) fn new(editor: &'a mut Editor) -> Ed<'a> {
        Ed {
            inner: Inner::Mut(editor),
        }
    }

    /// The editor lent, as `&Ed`, to a package's code that only reads it. Callers never
    /// hand out the value itself or `&mut` of it.
    pub(crate) fn shared(editor: &'a Editor) -> Ed<'a> {
        Ed {
            inner: Inner::Shared(editor),
        }
    }

    pub(crate) fn core(&self) -> &Editor {
        match &self.inner {
            Inner::Mut(editor) => editor,
            Inner::Shared(editor) => editor,
        }
    }

    pub(crate) fn core_mut(&mut self) -> &mut Editor {
        match &mut self.inner {
            Inner::Mut(editor) => editor,
            Inner::Shared(_) => unreachable!("a shared Ed is only ever lent as &Ed"),
        }
    }
}

/// Run `f` with `editor` lent as `&Ed`.
pub(crate) fn with_shared<R>(editor: &Editor, f: impl FnOnce(&Ed<'_>) -> R) -> R {
    f(&Ed::shared(editor))
}
