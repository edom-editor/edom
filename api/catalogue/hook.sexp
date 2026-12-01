;; hook.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Hooks and services"
       ""
       "Events many packages hear and questions the core asks (decision 0056)."))

(operation event
  (doc "The event named `name`, if there is one.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "event")
        (signature "(&self, name: &str) -> Option<EventInfo>")))

(operation hook-functions
  (doc "What runs on event `name`: each package that subscribed (`package helia`) and each"
       "Lisp function (`my-saved (init.rkt)`), in order. For describe-variable.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "hook_functions")
        (signature "(&self, name: &str) -> Vec<String>")))

(operation add-hook
  (doc "Subscribe to event `E` for this package: `ed.add_hook::<event::AfterSave>(|ed,"
       "buffer| ...)`, the core's events and those a package defines alike. The handler runs"
       "only while the package is enabled; outside a package's code (its `enable`) it is"
       "refused.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/hook.rs" "add_hook")
        (signature "<E: Hook>(&mut self, handler: E::Function) -> Result<(), WireError>")))

(operation provide
  (doc "Provide service `S` for this package: `ed.provide::<service::Save>(|ed, buffer|"
       "...)`, the core's services and those a package defines alike. Asked only while the"
       "package is enabled; outside a package's code it is refused.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/hook.rs" "provide")
        (signature "<S: Provide>(&mut self, provider: S::Function) -> Result<(), WireError>")))

(operation ed-define-hook
  (doc "Define hook `E` of this package (decision 0186): describe-variable lists it, and Lisp"
       "and Elisp hear it with `add-hook`, their functions called with its"
       "[`Hook::Args`]. A name the core's or another package's hook has is refused, as is a"
       "call outside the package's code (its `enable`). It goes when the package is disabled.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/hook.rs" "define_hook")
        (signature "<E: Hook>(&mut self) -> Result<(), WireError>")))

(operation ed-run-hook
  (doc "Run hook `E`, which this package defines (the core runs its own), with `args`: its"
       "native subscribers, each as its package, in the order they subscribed, with `call`"
       "(`ed.run_hook::<HeadChanged>(&(repo.clone(),), |ed, f| f(ed, &repo))`); then, once"
       "the command or batch that runs it is done, the Lisp functions on it, with `args` as"
       "values (when it was defined with [`Ed::define_hook`]).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/hook.rs" "run_hook")
        (signature "<E: Hook>(&mut self, args: &E::Args, call: impl Fn(&mut Ed<'_>, E::Function))")))

(operation providers
  (doc "The providers of service `S`, which a package defines (the core asks its own), in"
       "the order they were provided: `ed.providers::<VcBuffer>().into_iter().find_map(|f|"
       "f(ed, buffer))`.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/hook.rs" "providers")
        (signature "<S: Provide>(&self) -> Vec<S::Function>")))

(section
  (doc "# Hooks on the wire"))

(operation hookp
  (doc "Whether `name` is a hook a Lisp function may be added to (version 28): the core's,"
       "a mode's, or one a package defined (`define-hook`, `Ed::define_hook`). What"
       "elisp-lite's `add-hook` asks to know whether the hook is the registry's.")
  (args (name string))
  (returns bool)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query; Ed::event says what a hook is")
  (since 28))

(section
  (doc "# Hooks and services: requests of a runtime"
       ""
       "What a Lisp runtime asks of hooks and services (docs/reference/protocol.md §7)."))

(operation subscribe
  (doc "Add the runtime's function `function`, called through `handler`, to the hook `event`"
       "(version 11, decision 0056; Lisp's `add-hook`), in `buffer` alone when it is given."
       "`after-change` is `after-change-functions`. With no handler, `after-change` asks for"
       "every transaction's summary (version 2), which the host keeps itself.")
  (args (event symbol) (handler (or int nil)) (function (or symbol nil)) (buffer (or buffer nil)))
  (returns bool)
  (effect local) (decide subscribe) (answer sync) (wire request)
  (rust none "a native package hears a hook with Ed::add_hook, typed by its event")
  (dispatch (core add-lisp-hook "lisp_add_hook"
                  "(&mut self, hook: LispHook) -> Result<(), WireError>"))
  (since 2))

(operation unsubscribe
  (doc "Take the function `handler` names off its hook (version 11, Lisp's `remove-hook`)."
       "Answered whether it was there.")
  (args (handler int))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package's hook functions go with the package")
  (dispatch (core remove-lisp-hook "lisp_remove_hook" "(&mut self, handler: i64) -> bool"))
  (since 11))

(operation define-hook
  (doc "Define hook `name` of the registry, owned by the asking package (version 28,"
       "decision 0186): its functions are called with `args`; `owner-only` hooks are heard"
       "by the owner's code alone.")
  (args (name symbol) (doc string) (args (list-of symbol)) (owner-only bool))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package defines a typed hook with ed-define-hook")
  (dispatch (core define-lisp-hook "define_lisp_hook"
                  "(&mut self, spec: edom_core::package::HookSpec, package: &str) -> Result<(), WireError>"))
  (since 28))

(operation run-hook
  (doc "Run hook `name` with `args` (version 28, Emacs's `run-hook-with-args`), for the"
       "principal whose code asks (spec/packages/model.md#R19).")
  (args (name symbol) (args (list-of value)))
  (returns bool)
  (effect local) (decide run-hook) (answer sync) (wire request)
  (rust none "a native package runs a typed hook with ed-run-hook")
  (dispatch (core run-lisp-hook "lisp_run_hook"
                  "(&mut self, name: &str, args: Vec<Value>) -> Result<(), WireError>"))
  (since 28))

(operation provide-service
  (doc "Answer service `service` with the runtime's function `function` (version 28,"
       "decision 0186), as the asking package.")
  (args (service symbol) (function symbol))
  (returns bool)
  (effect local) (decide provide) (answer sync) (wire request)
  (rust none "a native package answers a typed service with Ed::provide")
  (dispatch (core provide-lisp-service "lisp_provide_service"
                  "(&mut self, service: &str, function: &str, package: &str) -> Result<(), WireError>"))
  (since 28))

(operation service-set
  (doc "Set the asking package's pushed answer of service `service` for `buffer`, or for"
       "every buffer (version 28, decision 0186): what the core reads while drawing, with no"
       "runtime asked (spec/packages/model.md#R15).")
  (args (service symbol) (buffer (or buffer nil)) (value value))
  (returns bool)
  (effect local) (decide provide) (answer sync) (wire request)
  (rust none "a native package answers a service when asked, on the editor's thread")
  (dispatch (core set-lisp-service "lisp_service_set"
                  "(&mut self, service: &str, buffer: Option<BufferId>, value: &Value, package: &str) -> Result<(), WireError>"))
  (since 28))
