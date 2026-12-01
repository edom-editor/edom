//! The web: web pages and their profiles.

use super::*;

/// # The web
///
/// Web pages and their profiles.
impl Ed<'_> {
    /// Ask for the next PDF web page `buffer` shows: it is downloaded instead of shown and
    /// handed to `then` once. `what` says what for. Replaces what waited for the page.
    pub fn web_capture_pdf(
        &mut self,
        buffer: BufferId,
        what: impl Into<String>,
        then: impl FnOnce(&mut Ed<'_>, PdfArrived) + Send + Sync + 'static,
    ) {
        self.core_mut()
            .web_capture_pdf(buffer, what, move |editor: &mut Editor, pdf| {
                then(&mut Ed::new(editor), pdf)
            })
    }
}
