//! Syntax highlighting: which language a buffer is, and keeping its tree up to date.
//!
//! A buffer that visits a file gets the language its name says ([`Language::for_path`]);
//! [`Editor::set_buffer_language`] changes it, and is what the Lisp will call. The buffer's
//! tree follows every edit as the edit is made (`buffer.rs`). Before a frame the host calls
//! [`Editor::update_syntax`], which reparses the buffers that windows show, each within a
//! budget on this thread or, past it, on a thread of its own; [`Editor::poll_background`]
//! picks up what those threads finish. docs/design/decisions/syntax.md has the reasons.

use std::time::Duration;

use edom_protocol::{BufferId, WireError};
use edom_syntax::{Language, Update};

use crate::Editor;

/// How long [`Editor::update_syntax`] lets the reparses of a frame run on the editor's
/// thread, shared by every shown buffer in turn (decision 0117): a buffer reached after it
/// is spent is reparsed on a thread of its own. An incremental reparse after a keystroke in
/// a 5,000-line file takes well under this (docs/design/measurements.md).
pub const SYNTAX_BUDGET: Duration = Duration::from_millis(2);

/// The largest buffer given a syntax tree, in bytes, as Emacs's
/// `treesit-max-buffer-size`: a larger one is plain text (spec/engine/syntax.md#R57).
pub const SYNTAX_MAX_BYTES: usize = 64 * 1024 * 1024;

impl Editor {
    /// The language buffer `id` is highlighted as.
    pub fn buffer_language(&self, id: BufferId) -> Option<Language> {
        self.buffer(id)?.language()
    }

    /// Highlight buffer `id` as `language`, or not at all with `None`. Its tree is parsed
    /// at the next [`Editor::update_syntax`]. A buffer of more than [`SYNTAX_MAX_BYTES`]
    /// stays plain text, as Emacs's tree-sitter modes refuse one past
    /// `treesit-max-buffer-size`.
    pub fn set_buffer_language(
        &mut self,
        id: BufferId,
        language: Option<Language>,
    ) -> Result<(), WireError> {
        let too_large = self.buf(id)?.rope().len_bytes() > SYNTAX_MAX_BYTES;
        let language = language.filter(|_| !too_large);
        if let Some(buffer) = self.tree.buffer_mut(id) {
            buffer.set_language(language);
        }
        // LaTeX-mode-hook: evil-tex-mode, as evil-tex is set up in Emacs.
        self.set_evil_tex_mode(id, language == Some(Language::Latex))
    }

    /// Give a buffer that visits `path` the language the file's name says, if it says one.
    /// Its major mode (decision 0061) gives it its language: `auto-mode-alist`, else the
    /// built-in mode of the language the name says.
    pub(crate) fn set_language_for_path(&mut self, id: BufferId, path: &std::path::Path) {
        self.set_auto_mode(id, path);
        // Packages give the file their modes (agda2-mode for a file of Agda's).
        self.packages_file_mode(id, path);
    }

    /// Bring the trees of the buffers shown in the current workspace's windows up to date,
    /// spending at most `budget` on all of them together on this thread (decision 0117);
    /// what does not fit goes to a thread of its own, whose tree [`Editor::poll_background`]
    /// picks up, and so does the reparse of a buffer that was slow to reparse last time.
    /// Call it before building a frame. Returns whether a tree changed here.
    pub fn update_syntax(&mut self, budget: Duration) -> bool {
        let start = std::time::Instant::now();
        let waker = self.broker.waker();
        let mut shown: Vec<BufferId> = self
            .windows()
            .into_iter()
            .filter_map(|window| self.window_buffer(window))
            .collect();
        shown.sort_unstable();
        shown.dedup();
        let mut changed = false;
        for id in shown {
            let Some(buffer) = self.tree.buffer_mut(id) else {
                continue;
            };
            let rope = buffer.rope().clone();
            if let Some(syntax) = buffer.syntax_mut() {
                let left = budget.saturating_sub(start.elapsed());
                changed |= syntax.update(&rope, left, waker.as_ref()) == Update::Parsed;
            }
        }
        changed
    }

    /// Take the trees parse threads have finished. Returns whether any arrived.
    pub(crate) fn syntax_poll(&mut self) -> bool {
        let mut changed = false;
        for id in self.buffers() {
            if let Some(syntax) = self.tree.buffer_mut(id).and_then(|b| b.syntax_mut()) {
                changed |= syntax.is_parsing() && syntax.poll();
            }
        }
        changed
    }

    /// Wait for every buffer's parse to finish and bring every tree up to date, however
    /// long it takes. For tests and for hosts that draw a frame and exit; never between
    /// keys.
    pub fn finish_syntax(&mut self) {
        for id in self.buffers() {
            let Some(buffer) = self.tree.buffer_mut(id) else {
                continue;
            };
            let rope = buffer.rope().clone();
            if let Some(syntax) = buffer.syntax_mut() {
                syntax.finish_now(&rope);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{KeyChord, MemFs};

    fn key(editor: &mut Editor, k: &str) {
        let chord: KeyChord = k.parse().unwrap();
        editor.handle_key(chord);
    }

    /// A buffer past 64 MiB gets no tree: plain text, as Emacs's tree-sitter modes past
    /// `treesit-max-buffer-size`.
    // spec: engine/syntax#R57
    #[test]
    fn a_buffer_past_64_mib_is_plain_text() {
        let mut editor = Editor::new();
        let id = editor.create_buffer("big.rs");
        let big = "x".repeat(SYNTAX_MAX_BYTES + 1);
        editor.tree.buffer_mut(id).unwrap().replace_all(&big);
        editor
            .set_buffer_language(id, Some(Language::Rust))
            .unwrap();
        assert_eq!(editor.buffer_language(id), None);
        let small = editor.create_buffer("small.rs");
        editor
            .set_buffer_language(small, Some(Language::Rust))
            .unwrap();
        assert_eq!(editor.buffer_language(small), Some(Language::Rust));
    }

    // spec: engine/syntax#R8
    #[test]
    fn a_visited_file_gets_the_language_of_its_name() {
        let fs = MemFs::new();
        fs.add_file("/p/main.rs", "fn main() {}\n");
        fs.add_file("/p/notes.txt", "plain\n");
        let mut editor = Editor::new();
        editor.set_file_system(std::sync::Arc::new(fs));
        let rust = editor.visit_file("/p/main.rs").unwrap();
        let plain = editor.visit_file("/p/notes.txt").unwrap();
        assert_eq!(editor.buffer_language(rust), Some(Language::Rust));
        assert_eq!(editor.buffer_language(plain), None);
        editor
            .set_buffer_language(plain, Some(Language::Markdown))
            .unwrap();
        assert_eq!(editor.buffer_language(plain), Some(Language::Markdown));
        editor.set_buffer_language(plain, None).unwrap();
        assert_eq!(editor.buffer_language(plain), None);
    }

    // spec: engine/syntax#R9, engine/syntax#R21, engine/syntax#R22
    #[test]
    fn typing_keeps_the_tree_up_to_date() {
        let mut editor = Editor::new();
        let id = editor.current_buffer();
        editor
            .set_buffer_language(id, Some(Language::Rust))
            .unwrap();
        editor.finish_syntax();
        for c in ["f", "n", "SPC", "x", "(", ")", "SPC", "{", "}"] {
            key(&mut editor, c);
            editor.update_syntax(Duration::from_secs(1));
            editor.poll_background();
        }
        editor.finish_syntax();
        let buffer = editor.buffer(id).unwrap();
        assert_eq!(buffer.text(), "fn x() {}");
        let syntax = buffer.syntax().unwrap();
        assert!(!syntax.is_stale());
        let spans = syntax.highlight_lines(buffer.rope(), 0..1);
        assert_eq!(spans[0][0].face, edom_syntax::Face::Keyword);
        assert_eq!(
            syntax.tree().unwrap().root_node().to_sexp(),
            "(source_file (function_item name: (identifier) parameters: (parameters) body: (block)))"
        );
        // Undo is an edit like any other.
        key(&mut editor, "C-/");
        editor.finish_syntax();
        let buffer = editor.buffer(id).unwrap();
        let syntax = buffer.syntax().unwrap();
        let fresh = {
            let mut fresh = edom_syntax::Syntax::new(Language::Rust);
            fresh.finish_now(buffer.rope());
            fresh.tree().unwrap().root_node().to_sexp()
        };
        assert_eq!(syntax.tree().unwrap().root_node().to_sexp(), fresh);
    }
}
