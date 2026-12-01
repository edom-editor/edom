//! Keys: keymap layers and bindings outside a command's own `.keys(..)`, and evil's states.

use super::*;

/// # Keys
///
/// Keymap layers and bindings outside a command's own `.keys(..)`, and evil's states.
impl Ed<'_> {
    /// Bind each `(key, command)` of `bindings` in `layer` (keys as `"C-c u"`), as Emacs's
    /// `keymap-set`: the way to bind keys outside a command's own `.keys(..)`. A key
    /// written `"<remap> <kill-line>"` (or `"[remap kill-line]"`) remaps the command: where
    /// the layer applies, keys that would run `kill-line` run `command` (decision 0100). A
    /// binding is taken back when the package is disabled. Stops at the first key that does
    /// not parse or layer that is not defined.
    pub fn keys(&mut self, layer: &str, bindings: &[(&str, &str)]) -> Result<(), WireError> {
        for (key, command) in bindings {
            self.core_mut().bind_key_str(layer, key, command)?;
        }
        Ok(())
    }

    /// Bind `key` in `layer` to the layer `keymap` as a prefix: the keys after it are
    /// looked up in `keymap`'s bindings, as Emacs binds a key to a keymap
    /// (`(keymap-set global-map "C-c p" my-prefix-map)`, decision 0100). `keymap` is
    /// usually a layer the package defines and enables nowhere; it need not exist yet.
    /// Binding through the key (`"C-c p f"`) binds in `keymap`. Taken back when the
    /// package is disabled.
    pub fn bind_keymap(&mut self, layer: &str, key: &str, keymap: &str) -> Result<(), WireError> {
        let seq: KeySeq = key
            .parse()
            .map_err(|e| WireError::new(edom_core::error_kind::BAD_KEY, format!("{e}")))?;
        self.core_mut().bind_keymap(layer, &seq, keymap)
    }
}
