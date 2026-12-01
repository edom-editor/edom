;; setting.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Settings on the wire"))

(operation setting
  (doc "The value of a setting (version 10, decision 0055): the core's (`fill-column`), a"
       "package's (`helia-author`) or one the Lisp defined, in the query's buffer when the"
       "buffer has its own.")
  (args (name string))
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 10))

(operation setting-type
  (doc "A setting's type, as the Lisp writes it: `\"(choice auto paper ember)\"`, `\"int\"`"
       "(version 14, decision 0079), so that the Lisp reads a choice back as a symbol.")
  (args (name string))
  (returns string)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 14))

(section
  (doc "# Settings"
       ""
       "One read and one write path for every setting, the core's by name (`fill-column`) and a"
       "package's as `PACKAGE-NAME` (`helia-author`, decision 0133); decisions 0054 and 0091."))

(operation ed-setting
  (doc "The value of setting `name`, read as `T`: a core setting by its name (`font`), a"
       "package's as `PACKAGE-NAME` (`helia-author`, decision 0133): what was set, else the default. `None`"
       "when it is unset with no default (nil), when no such setting is known, or when its"
       "value is not a `T` (a setting's value always has its type, so that is a bug in the"
       "reader). A package reads its settings here when it needs them and keeps no copy"
       "(decision 0054).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/setting.rs" "setting")
        (signature "<T: FromSetting>(&self, name: &str) -> Option<T>")))

(operation setting-value
  (doc "The value of setting `name` as it is kept, without reading it as a type: the core's"
       "by its name, a package's as `PACKAGE-NAME`. `None` when no such setting is known.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/setting.rs" "setting_value")
        (signature "(&self, name: &str) -> Option<Value>")))

(operation setting-spec
  (doc "What setting `name` is (its kind, default and doc): the core's by its name, a"
       "package's as `PACKAGE-NAME`.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/setting.rs" "setting_spec")
        (signature "(&self, name: &str) -> Option<SettingSpec>")))

(operation set-setting
  (doc "Set setting `name` to `value` (nil puts the default back), as `setopt` does: the"
       "core's by its name, a package's as `PACKAGE-NAME`. Checked against its kind; a"
       "package's `on_set` hears of it, and may refuse it, which puts the old value back."
       "A setting naming a program ([`crate::package::SettingKind::Program`]) is refused:"
       "what programs edom runs is the owner's to say (decision 0101).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/setting.rs" "set_setting")
        (signature "(&mut self, name: &str, value: Value) -> Result<(), WireError>")))

(section
  (doc "# Settings: requests of a runtime"
       ""
       "The settings a Lisp runtime defines (docs/reference/protocol.md §7)."))

(operation define-setting
  (doc "Define setting `name` of the asking file's package (version 10, decision 0055;"
       "Emacs's `defcustom`): its type `kind`, `default`, and whether it may be set per"
       "buffer. Answered with its value.")
  (args (name symbol) (kind value) (default value) (doc string) (local bool) (source source))
  (returns value)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package's settings are in its manifest")
  (dispatch (core define-lisp-setting "define_lisp_setting"
                  "(&mut self, def: LispSettingDef) -> Result<Value, WireError>"))
  (since 10))
