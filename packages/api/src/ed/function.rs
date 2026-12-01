//! Functions: the export registry's function cells, defined and called by name (decision
//! 0184, docs/design/package-model.md §2.1 to §2.4).

use super::*;

/// # Functions
///
/// The export registry's functions (decision 0184): a package defines its extension
/// points with [`Ed::define_function`], and any language calls them by name. A call is
/// decided for the request that makes it: another principal than the function's package
/// needs a `function` grant, and the function runs in the caller's chain.
impl Ed<'_> {
    /// Define a function of this package (decision 0184): answered at once, owned by the
    /// package. A name another package's function holds is refused with
    /// `NAME is already PACKAGE's` (spec/packages/model.md#R7).
    pub fn define_function(&mut self, function: Function) -> Result<(), WireError> {
        self.core_mut().define_function(function.into_core())
    }

    /// Call function `name` with `args`; `then` runs with its value, or why it failed, on the
    /// editor's thread: before this returns when the function is answered at once (or the
    /// call is refused), later when a Lisp runtime answers it (spec/packages/model.md#R14).
    pub fn call(
        &mut self,
        name: &str,
        args: Vec<Value>,
        then: impl FnOnce(&mut Ed<'_>, Result<Value, WireError>) + Send + 'static,
    ) {
        self.core_mut()
            .call_function(name, args, move |editor: &mut Editor, value| {
                then(&mut Ed::new(editor), value)
            })
    }

    /// Call function `name` with `args` and return its value: only a function answered at
    /// once. One a Lisp runtime answers fails with `not-sync`: nothing on the editor's
    /// thread waits for a runtime (invariant 5, spec/packages/model.md#R14).
    pub fn call_sync(&mut self, name: &str, args: Vec<Value>) -> Result<Value, WireError> {
        self.core_mut().call_function_sync(name, args)
    }
}
