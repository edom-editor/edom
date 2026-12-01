;; package.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Packages on the wire"))

(operation packages
  (doc "Every package (version 7, decision 0039), as `(\"name\" \"kind\" \"version\" ENABLED"
       "((\"key\" VALUE) ...))` lists by name.")
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 7))

(operation api-info
  (doc "The catalogue as data (version 29, decision 0193), as Neovim's `nvim_get_api_info`:"
       "the protocol version, the types, and every operation a runtime reaches over the wire"
       "(its name, group, wire kind, arguments and their types, what it returns, its effect"
       "class, the check that decides it, the grants a guarded principal needs, how it"
       "answers, its version and its doc), so that a client library in another language can"
       "be generated. Interface, not data: answered to every principal alike.")
  (returns value)
  (effect pure) (decide query) (grants) (answer sync) (wire query)
  (rust none "Rust has the catalogue itself, edom_protocol::api_info")
  (since 29))

(operation library-approval
  (doc "Whether the Elisp library at `path` (a file, or a directory holding one) may run as"
       "the owner (version 23, spec/security/principals.md#R70): the owner's runtime asks"
       "before `elisp-package` loads it. Answered `((FILE SHA256) ...)`, the files the owner"
       "approved by their content and their digests, which the runtime checks each file it"
       "reads against; refused `not-approved` when he has not. Answered once he has said,"
       "so the answer may come later than other replies.")
  (args (path string))
  (returns value)
  (effect pure) (decide query) (answer async) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (dispatch (core library-approval "library_approval"
                  "(&mut self, path: &str) -> edom_core::library_approval::LibraryAnswer"))
  (since 23))

(section
  (doc "# The package"
       ""
       "What a package keeps and asks of the package system: whether packages are enabled, and its own"
       "state, which goes when it is disabled."))

(operation package-enabled
  (doc "Whether `name` is registered and enabled.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "package_enabled")
        (signature "(&self, name: &str) -> bool")))

(operation ed-packages
  (doc "Every registered package, native and Lisp, by name.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "packages")
        (signature "(&self) -> Vec<PackageInfo>")))

(operation noninteractive
  (doc "Whether the session is not one the owner sees (Emacs's `noninteractive`): a test, a"
       "bench, a scripted run (decision 0151). What only the owner's session does (starting"
       "servers, finding programs outside `PATH`, fetching ahead) waits for it to be false.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "noninteractive")
        (signature "(&self) -> bool")))

(operation user-data-dir
  (doc "Where this session keeps what it remembers (Emacs's `user-emacs-directory`), if it"
       "keeps anything: the default place of a package's files, unless a setting of the"
       "package's names another.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "user_data_dir")
        (signature "(&self) -> Option<&Path>")))

(operation init-done
  (doc "Whether `after-init-hook` has run: a package enabled after the init files loaded"
       "does then what it would have done in that hook.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "init_done")
        (signature "(&self) -> bool")))

(operation set-package-state
  (doc "Keep `state` for the package whose code runs now, one value per type. It is"
       "dropped when the package is disabled.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/package.rs" "set_package_state")
        (signature "<T: Any + Send + Sync>(&mut self, state: T)")))

(operation package-state
  (doc "The state of type `T` a package keeps, if any.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/package.rs" "package_state")
        (signature "<T: Any + Send + Sync>(&self) -> Option<&T>")))

(operation package-state-or-default
  (doc "The state of type `T` a package keeps, made with its default first if there is none:"
       "what a package's own `fn state(ed)` accessor is (R36 of spec/packages/model.md).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/package.rs" "package_state_or_default")
        (signature "<T: Any + Send + Sync + Default>(&mut self) -> &mut T")))

(operation package-state-mut
  (doc "The state of type `T` a package keeps, if any, to change.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/package.rs" "package_state_mut")
        (signature "<T: Any + Send + Sync>(&mut self) -> Option<&mut T>")))

(section
  (doc "# Packages: requests of a runtime"
       ""
       "What a Lisp runtime asks of the package system (docs/reference/protocol.md §7)."))

(operation define-package
  (doc "Declare the package of the file `source` (version 9, decision 0050): its name, kind"
       "(`lisp` or `elisp`), version, summary and the packages it needs. Answered whether it"
       "was new.")
  (args (name symbol) (kind symbol) (version string) (description string)
        (depends (list-of symbol)) (source path))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package's manifest is its NativePackage")
  (dispatch (core define-lisp-package "define_lisp_package"
                  "(&mut self, manifest: LispManifest) -> Result<bool, WireError>"))
  (since 9))

(operation package-loaded
  (doc "A package the core asked the runtime to load has loaded, or failed to with `error`"
       "(version 12, decision 0082). A notification.")
  (args (name symbol) (error (or value nil)))
  (effect local) (decide none) (answer sync) (wire notification)
  (rust none "a native package is loaded by the core itself")
  (dispatch (core package-loaded "package_loaded"
                  "(&mut self, name: &str, result: Result<(), WireError>)"))
  (since 12))
