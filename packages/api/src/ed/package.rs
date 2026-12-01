//! The package: what a package keeps and asks of the package system: whether packages are enabled,
//! and its own state, which goes when it is disabled.

use super::*;

/// # The package
///
/// What a package keeps and asks of the package system: whether packages are enabled, and its own
/// state, which goes when it is disabled.
impl Ed<'_> {
    /// Keep `state` for the package whose code runs now, one value per type. It is
    /// dropped when the package is disabled.
    pub fn set_package_state<T: Any + Send + Sync>(&mut self, state: T) {
        self.core_mut().set_package_state(state)
    }

    /// The state of type `T` a package keeps, if any.
    pub fn package_state<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.core().package_state()
    }

    /// The state of type `T` a package keeps, made with its default first if there is none:
    /// what a package's own `fn state(ed)` accessor is (R36 of spec/packages/model.md).
    pub fn package_state_or_default<T: Any + Send + Sync + Default>(&mut self) -> &mut T {
        self.core_mut().package_state_or_default()
    }

    /// The state of type `T` a package keeps, if any, to change.
    pub fn package_state_mut<T: Any + Send + Sync>(&mut self) -> Option<&mut T> {
        self.core_mut().package_state_mut()
    }
}
