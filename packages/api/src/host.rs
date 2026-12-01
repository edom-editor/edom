//! For front ends and tests, which hold the [`Editor`] itself: register packages, and lend
//! the editor as an [`Ed`] to call a package's own interface (helia's `set_helia_socket`,
//! `jinx`'s `set_spell_language`).
//!
//! A package cannot use these: it is never given an `Editor`.

use edom_core::Editor;

use crate::package::NativePackage;
use crate::Ed;

/// Register `package` with `editor`: enabled unless its manifest or the owner says
/// otherwise.
pub fn register(editor: &mut Editor, package: NativePackage) {
    editor.register_package(package.into_core());
}

/// The core's form of `package`, for a front end that registers it itself.
pub fn native(package: NativePackage) -> edom_core::NativePackage {
    package.into_core()
}

/// `editor` lent as an `Ed`.
pub fn ed(editor: &mut Editor) -> Ed<'_> {
    Ed::new(editor)
}

/// Serve a runtime's `request` (decision 0189): the one way a runtime's host reaches the
/// core for what a runtime asks, through the method of the core or of `Ed` that the
/// catalogue's binding names. Made inside the principal and chain the request is for.
pub fn dispatch<R: crate::dispatch::Request>(editor: &mut Editor, request: R) -> R::Reply {
    crate::dispatch::serve(editor, request)
}

/// Run `f` with `editor` lent as `&Ed`, to read it as a package does.
pub fn with_ed<R>(editor: &Editor, f: impl FnOnce(&Ed<'_>) -> R) -> R {
    crate::ed::with_shared(editor, f)
}

/// The editor lent as an `Ed`, to call a package's methods on: `editor.api()` for any,
/// `editor.view()` for those that only read.
pub trait Host {
    fn api(&mut self) -> Ed<'_>;
    fn view(&self) -> View<'_>;
}

impl Host for Editor {
    fn api(&mut self) -> Ed<'_> {
        Ed::new(self)
    }

    fn view(&self) -> View<'_> {
        View(Ed::shared(self))
    }
}

/// The editor lent to read, as `&Ed` ([`Host::view`]): it derefs to `&Ed` and never to
/// `&mut Ed`.
pub struct View<'a>(Ed<'a>);

impl<'a> std::ops::Deref for View<'a> {
    type Target = Ed<'a>;

    fn deref(&self) -> &Ed<'a> {
        &self.0
    }
}
