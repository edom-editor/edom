//! Modes: minor modes (decision 0057) and major modes (decision 0061).

use super::*;

/// # Modes
///
/// Minor modes (decision 0057) and major modes (decision 0061).
impl Ed<'_> {
    /// Define a minor mode: its command (and `global-NAME`), its setting, its hook and its
    /// entry of `describe-mode`. Defining a mode again replaces it. Refused when its name is
    /// a setting that is not a mode's.
    pub fn define_mode(&mut self, mode: Mode) -> Result<(), WireError> {
        self.core_mut().define_mode(mode.into_core())
    }
}
