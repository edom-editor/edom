//! The system's spell checker for the editor's jinx-mode (decision 0030): NSSpellChecker,
//! through `edom_webview::spell`. The editor calls it from a thread of its own.

use std::collections::HashMap;
use std::sync::Mutex;

use petra::edom_core::SpellChecker;

/// NSSpellChecker, with each language edom names (`en_US`) resolved once to one the
/// system has (`en`).
#[derive(Default)]
pub struct SystemSpell {
    resolved: Mutex<HashMap<String, Option<String>>>,
}

impl SystemSpell {
    fn language(&self, language: &str) -> Option<String> {
        let mut resolved = self
            .resolved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        resolved
            .entry(language.to_owned())
            .or_insert_with(|| edom_webview::spell::resolve_language(language))
            .clone()
    }
}

impl SpellChecker for SystemSpell {
    fn misspelled(&self, words: &[String], language: &str) -> Vec<usize> {
        edom_webview::spell::misspelled(words, self.language(language).as_deref())
    }

    fn suggestions(&self, word: &str, language: &str) -> Vec<String> {
        edom_webview::spell::suggestions(word, self.language(language).as_deref())
    }

    fn languages(&self) -> Vec<String> {
        edom_webview::spell::languages()
    }
}
