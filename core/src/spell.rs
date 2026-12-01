//! The spell checker the front end gives (decision 0030): the system's in the app
//! (NSSpellChecker, through `edom_webview::spell`), a fake in tests. Spell checking itself,
//! its commands, its underlines and their face, is a package's; the core keeps the
//! checker as it keeps other services of the platform.

use std::sync::Arc;

use crate::editor::Editor;

/// A spell checker: judges words in a language. The app's is the system's; tests give a
/// fake.
pub trait SpellChecker: Send + Sync {
    /// Which of `words` are misspelled in `language` (`en_US`): their indices.
    fn misspelled(&self, words: &[String], language: &str) -> Vec<usize>;
    /// Corrections for `word`, best first.
    fn suggestions(&self, word: &str, language: &str) -> Vec<String>;
    /// The languages it knows, for `jinx-languages`.
    fn languages(&self) -> Vec<String> {
        Vec::new()
    }
}

impl Editor {
    /// Use `checker` for spell checking (none: nothing is checked).
    pub fn set_spell_checker(&mut self, checker: Option<Arc<dyn SpellChecker>>) {
        self.spell_checker = (checker, self.spell_checker.1 + 1);
    }

    /// The spell checker, if the front end gave one.
    pub fn spell_checker(&self) -> Option<Arc<dyn SpellChecker>> {
        self.spell_checker.0.clone()
    }

    /// A number that changes each time a checker is given: what an earlier one said is
    /// not to be trusted after.
    pub fn spell_checker_serial(&self) -> u64 {
        self.spell_checker.1
    }
}
