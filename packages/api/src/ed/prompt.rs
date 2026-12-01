//! Prompts and messages: the minibuffer, pickers, transient menus, exports and the echo area.

use super::*;

/// # Prompts and messages
///
/// The minibuffer, pickers, transient menus, exports and the echo area.
impl Ed<'_> {
    /// For each of `texts`, its place in [`Ed::pick_order`] (`u32::MAX` if never
    /// picked); empty if nothing was picked from `list`.
    pub fn picked_places<S: AsRef<str>>(&self, list: &str, texts: &[S]) -> Vec<u32> {
        self.core().picked_places(list, texts)
    }

    /// Add a completion function for this package (Emacs's `completion-at-point-functions`,
    /// spec/packages/model.md R72): asked for the candidates at point after a pause in
    /// typing or at `completion-at-point`, and, when it promised them for later, told by
    /// `cancel` that typing went elsewhere; `exit` runs after one of its candidates was put
    /// in. It goes when the package is disabled.
    pub fn add_completion_function(
        &mut self,
        name: &str,
        complete: crate::completion::CompleteFn,
        cancel: Option<fn(&mut Ed<'_>)>,
        exit: Option<crate::completion::ExitFn>,
    ) {
        let complete: edom_core::completion::CompletionFn =
            Arc::new(move |editor: &mut Editor, buffer, trigger| {
                complete(&mut Ed::new(editor), buffer, trigger)
            });
        let cancel = cancel.map(|cancel| -> edom_core::completion::CompletionCancelFn {
            Arc::new(move |editor: &mut Editor| cancel(&mut Ed::new(editor)))
        });
        let exit = exit.map(|exit| -> edom_core::completion::CompletionExitFn {
            Arc::new(move |editor: &mut Editor, info| exit(&mut Ed::new(editor), info))
        });
        self.core_mut()
            .add_completion_function(edom_core::completion::CompletionFunction {
                name: name.to_owned(),
                complete,
                cancel,
                exit,
            });
    }

    /// Open a prompt: make the minibuffer the current buffer and read a string there. With
    /// evil on the minibuffer starts in insert state. Fails if a prompt is already active.
    pub fn prompt(&mut self, prompt: Prompt) -> Result<(), WireError> {
        self.core_mut().prompt(prompt.into_core())
    }

    /// Ask a yes-or-no question in the minibuffer and run `yes` if the answer is yes. `RET`
    /// on an empty input answers no.
    pub fn confirm(
        &mut self,
        question: &str,
        yes: impl Fn(&mut Ed<'_>) -> Result<AfterPrompt, WireError> + Send + Sync + 'static,
    ) -> Result<(), WireError> {
        self.core_mut()
            .confirm(question, move |editor: &mut Editor| {
                yes(&mut Ed::new(editor))
            })
    }

    /// Make `menu` known without a command of its own: one that opens it with
    /// [`Ed::transient_open`] and values of its own.
    pub fn register_transient(&mut self, menu: Menu) {
        self.core_mut().register_transient(menu.into_core())
    }

    /// Make `menu` known and define the command named after it, which opens it for the
    /// current buffer, documented by `doc` and bound to `bindings` (`(layer, key)`).
    pub fn define_transient(
        &mut self,
        menu: Menu,
        doc: &str,
        source: SourceLoc,
        bindings: &[(&str, &str)],
    ) {
        self.core_mut()
            .define_transient(menu.into_core(), doc, source, bindings)
    }
}
