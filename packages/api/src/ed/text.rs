//! Text: a buffer's text and point, edits through the transaction log, ranges, the kill ring and
//! input methods.

use super::*;

/// # Text
///
/// A buffer's text and point, edits through the transaction log, ranges, the kill ring and input
/// methods.
impl Ed<'_> {
    /// Run `f` against `buffer` as one transaction. If `f` fails, everything it did is rolled
    /// back and nothing is logged.
    pub fn edit<R>(
        &mut self,
        buffer: BufferId,
        source: TxnSource,
        invoke: Option<InvokeId>,
        f: impl FnOnce(&mut Recorder<'_>) -> Result<R, WireError>,
    ) -> Result<(R, u64), WireError> {
        self.core_mut().edit(buffer, source, invoke, f)
    }

    /// Define input method `name` for this package (decision 0152): `title` is what the mode
    /// line shows while it is on, `about` a line on what it is, `parent` the method whose
    /// translations it takes in too (read first, its pairs lent to the source), and `source`
    /// makes, on the editor's thread, what reads its table on a thread of its own as this
    /// package. The method goes when the package is disabled.
    pub fn define_input_method(
        &mut self,
        name: &'static str,
        title: &'static str,
        about: &'static str,
        parent: Option<InputMethod>,
        source: crate::input_method::SourceFn,
    ) -> InputMethod {
        let mut def = edom_core::InputMethodDef::new(name, title, about);
        if let Some(parent) = parent {
            def = def.parent(parent.name());
        }
        let source: edom_core::input_method::SourceFn =
            Arc::new(move |editor: &Editor| crate::ed::with_shared(editor, source));
        self.core_mut().define_input_method(def.source(source))
    }
}
