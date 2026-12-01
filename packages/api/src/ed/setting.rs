//! Settings: one read and one write path for every setting, the core's by name (`fill-column`) and
//! a package's as `PACKAGE-NAME` (`helia-author`, decision 0133); decisions 0054 and 0091.

use super::*;

/// # Settings
///
/// One read and one write path for every setting, the core's by name (`fill-column`) and a
/// package's as `PACKAGE-NAME` (`helia-author`, decision 0133); decisions 0054 and 0091.
impl Ed<'_> {
    /// The value of setting `name`, read as `T`: a core setting by its name (`font`), a
    /// package's as `PACKAGE-NAME` (`helia-author`, decision 0133): what was set, else the default. `None`
    /// when it is unset with no default (nil), when no such setting is known, or when its
    /// value is not a `T` (a setting's value always has its type, so that is a bug in the
    /// reader). A package reads its settings here when it needs them and keeps no copy
    /// (decision 0054).
    pub fn setting<T: FromSetting>(&self, name: &str) -> Option<T> {
        self.core().setting(name)
    }

    /// The value of setting `name` as it is kept, without reading it as a type: the core's
    /// by its name, a package's as `PACKAGE-NAME`. `None` when no such setting is known.
    pub fn setting_value(&self, name: &str) -> Option<Value> {
        self.core().package_setting("", name)
    }

    /// What setting `name` is (its kind, default and doc): the core's by its name, a
    /// package's as `PACKAGE-NAME`.
    pub fn setting_spec(&self, name: &str) -> Option<SettingSpec> {
        self.core().package_setting_spec("", name)
    }

    /// Set setting `name` to `value` (nil puts the default back), as `setopt` does: the
    /// core's by its name, a package's as `PACKAGE-NAME`. Checked against its kind; a
    /// package's `on_set` hears of it, and may refuse it, which puts the old value back.
    /// A setting naming a program ([`crate::package::SettingKind::Program`]) is refused:
    /// what programs edom runs is the owner's to say (decision 0101).
    pub fn set_setting(&mut self, name: &str, value: Value) -> Result<(), WireError> {
        if self
            .setting_spec(name)
            .is_some_and(|spec| spec.names_programs())
        {
            return Err(WireError::new(
                edom_core::grants::NOT_GRANTED,
                format!(
                    "{name} names a program edom runs, which only the owner sets (in an init \
                     file, or with M-x customize-set-variable), not a package"
                ),
            ));
        }
        let core = self.core_mut();
        match core.setting_spec(name) {
            Some(_) => core.set_setting(name, value),
            None => core.package_set("", name, value),
        }
    }
}
