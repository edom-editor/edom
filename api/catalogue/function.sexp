;; function.sexp: see docs/design/package-model.md §1 and §2, decisions 0183 and 0184.

(section
  (doc "# Functions"
       ""
       "The export registry's functions (decision 0184): a package defines its extension"
       "points with [`Ed::define_function`], and any language calls them by name. A call is"
       "decided for the request that makes it: another principal than the function's package"
       "needs a `function` grant, and the function runs in the caller's chain."))

(operation ed-define-function
  (doc "Define a function of this package (decision 0184): answered at once, owned by the"
       "package. A name another package's function holds is refused with"
       "`NAME is already PACKAGE's` (spec/packages/model.md#R7).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/function.rs" "define_function")
        (signature "(&mut self, function: Function) -> Result<(), WireError>")))

(operation ed-call
  (doc "Call function `name` with `args`; `then` runs with its value, or why it failed, on the"
       "editor's thread: before this returns when the function is answered at once (or the"
       "call is refused), later when a Lisp runtime answers it (spec/packages/model.md#R14).")
  (effect (at-most caller)) (decide call-function) (answer async) (wire none)
  (rust (hand "ed/function.rs" "call")
        (signature "(&mut self, name: &str, args: Vec<Value>, then: impl FnOnce(&mut Ed<'_>, Result<Value, WireError>) + Send + 'static)")))

(operation call-sync
  (doc "Call function `name` with `args` and return its value: only a function answered at"
       "once. One a Lisp runtime answers fails with `not-sync`: nothing on the editor's"
       "thread waits for a runtime (invariant 5, spec/packages/model.md#R14).")
  (effect (at-most caller)) (decide call-function) (answer sync) (wire none)
  (rust (hand "ed/function.rs" "call_sync")
        (signature "(&mut self, name: &str, args: Vec<Value>) -> Result<Value, WireError>")))

(section
  (doc "# Functions on the wire"))

(operation fboundp
  (doc "Whether `name` is a function of the export registry (version 26, decision 0184):"
       "what elisp-lite's `symbol-function` and the control Lisp's calls of a name they do"
       "not define fall back to. A command is not a function here; `run-command` runs it.")
  (args (name string))
  (returns bool)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query; Ed::call reaches the function itself")
  (since 26))

(section
  (doc "# Functions: requests of a runtime"
       ""
       "The function cells a Lisp runtime defines and calls (docs/reference/protocol.md §7)."))

(operation define-function
  (doc "Define the function cell `name`, owned by the asking file's package, run by the"
       "runtime that defined it (version 26, decision 0184).")
  (args (name symbol) (doc string) (source source) (effect effect))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package defines a function with its closure, ed-define-function")
  (dispatch (core define-lisp-function "define_lisp_function"
                  "(&mut self, name: &str, doc: &str, source: SourceLoc, effect: Effect, package: &str) -> Result<(), WireError>"))
  (since 26))

(operation call
  (doc "Call function `function` with `args` (version 26, decision 0184), decided for the"
       "asking principal and its chain: answered with its value at once when the core or a"
       "native package answers it, later when a Lisp runtime runs it.")
  (args (function symbol) (args (list-of value)))
  (returns value)
  (effect (at-most caller)) (decide call-function) (answer async) (wire request)
  (rust none "a native package calls with ed-call and Ed::call_sync")
  (dispatch (core call-function-for-invoke "call_function_for_invoke"
                  "(&mut self, invoke: Option<InvokeId>, class: Option<Effect>, name: &str, args: Vec<Value>) -> Result<Result<Value, FunctionCall>, WireError>"))
  (since 26))
