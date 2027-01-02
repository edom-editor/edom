;; command.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Commands"
       ""
       "Defining commands, asking about them and running them (decision 0059)."))

(operation command
  (doc "The command named `name`, if one is defined.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "command")
        (signature "(&self, name: &str) -> Option<&CommandSpec>")))

(operation command-guarded-label
  (doc "`[PACKAGE]` for a command a guarded package defined, to show beside its name"
       "wherever it is offered or described (spec/input/commands.md#R98); `None` for"
       "edom's and the owner's.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "command_guarded_label")
        (signature "(&self, name: &str) -> Option<String>")))

(operation run-command-with-args
  (doc "Run a command by name with arguments. A native command finds them in"
       "[`Invocation::args`]; for a Lisp command they are the `args` of the invocation handed"
       "back.")
  (effect (at-most caller)) (decide none) (answer sync) (wire none)
  (rust (forward "run_command_with_args")
        (signature "(&mut self, name: &str, prefix_arg: Option<i64>, args: Vec<Value>) -> KeyOutcome")))

(operation run-command-as
  (doc "Run a command by name with arguments for `principal`, as work kept for it runs"
       "later (API 30, spec/security/principals.md#R76): pass what [`Ed::principal`] said"
       "when the work was kept. The owner's proof is replayed here whatever is passed: a"
       "key's proof lasts its event (R91).")
  (effect (at-most caller)) (decide none) (answer sync) (wire none)
  (rust (hand "ed/command.rs" "run_command_as")
        (signature "(&mut self, principal: crate::principal::Principal, name: &str, prefix_arg: Option<i64>, args: Vec<Value>) -> KeyOutcome")))

(operation then-run-lisp
  (doc "Have the Lisp command `name` run with `args` once the command that calls this has"
       "returned, as the rest of the owner's key (spec/packages/api.md#R51).")
  (effect (at-most caller)) (decide none) (answer sync) (wire none)
  (rust (hand "ed/command.rs" "then_run_lisp")
        (signature "(&mut self, name: &str, args: Vec<Value>) -> Result<(), WireError>")))

(operation where-is
  (doc "Every `(layer, key sequence)` bound to `command`, whether or not the layer is active.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "where_is")
        (signature "(&self, command: &str) -> Vec<(String, KeySeq)>")))

(operation ed-define-command
  (doc "Define a native command (decision 0059):"
       "`ed.define_command(Command::new(name, effect, doc, here!()).keys(..).run(f))`."
       "Defining a command again replaces it.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/command.rs" "define_command")
        (signature "(&mut self, command: Command)")))

(operation ed-advise
  (doc "Put advice on the command or function `name` (decision 0185, Emacs's"
       "`advice-add`): `how` is one of nadvice's combinators, `props` its `depth` and `name`."
       "`advice` is called with the editor, the invocation (a function's arguments are its"
       "`args`) and `next`, the rest of the advice and the original, which `:around` advice"
       "runs or not; its value is what the combinator makes of it (the new argument list for"
       "`:filter-args`; for `:filter-return` it is called with the value as its only"
       "argument). The advice runs wherever the command or function is run through the"
       "registry, at any depth, as this package, held to the command's effect class. What"
       "it advises need not exist yet, but must be native: a Lisp runtime's command or"
       "function is refused with `not-sync`. Advising another principal's is decided for the"
       "request served now (spec/packages/model.md#R18).")
  (effect local) (decide advise) (answer sync) (wire none)
  (rust (hand "ed/command.rs" "advise")
        (signature "(&mut self, name: &str, how: AdviceHow, advice: impl Fn(&mut Ed<'_>, &Invocation, &dyn Fn(&mut Ed<'_>, &Invocation) -> Result<Value, WireError>) -> Result<Value, WireError> + Send + Sync + 'static, props: AdviceProps) -> Result<AdviceId, WireError>")))

(operation ed-unadvise
  (doc "Take back advice [`Ed::advise`] added. Returns whether it was there.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/command.rs" "unadvise")
        (signature "(&mut self, id: AdviceId) -> bool")))

(operation unadvise-named
  (doc "Take back the advice this package put on `name` with the `name` property `label`."
       "Returns whether there was one.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/command.rs" "unadvise_named")
        (signature "(&mut self, name: &str, label: &str) -> bool")))

(section
  (doc "# Commands: requests of a runtime"
       ""
       "The commands and advice a Lisp runtime defines and runs (docs/reference/protocol.md"
       "§7)."))

(operation define-command
  (doc "Define the Lisp command `name` of the asking file (version 1), declared `effect`;"
       "its invokes go to the runtime that defined it. A native command keeps its name.")
  (args (name symbol) (effect effect) (doc string) (source source))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package defines a command with its handler, ed-define-command")
  (dispatch (core define-lisp-command "define_lisp_command"
                  "(&mut self, spec: CommandSpec, package: String)"))
  (since 1))

(operation run-command
  (doc "Run `command` with `args` as M-x runs it, in `buffer` (the invoke's without one),"
       "inside the invoke that asks (version 3), or, outside one, a native command for an"
       "init file while the runtime loads it (version 6). Answered `(REV PROMPT VALUE)`:"
       "the buffer's revision, whether a prompt is open and the command's value (version"
       "26); a Lisp command answers once it is done.")
  (args (command symbol) (args (list-of value)) (prefix-arg (or int nil)) (buffer (or buffer nil))
        (original bool))
  (returns value)
  (effect (at-most caller)) (decide run-command) (answer async) (wire request)
  (rust none "a native package runs a command with Ed::run_command_with_args or ed.run_command_as")
  (dispatch (core run-command-for-invoke "run_command_for_invoke_by"
                  "(&mut self, invoke: InvokeId, caller: (&str, Effect), principal: edom_core::principal::Principal, buffer: BufferId, name: &str, prefix_arg: Option<i64>, args: Vec<Value>, original: bool) -> Result<Option<RemoteInvocation>, WireError>")
            (hand run-command-while-loading "dispatch/mod.rs"))
  (since 3))

(operation done
  (doc "The invoke `id` has ended with `result` (version 1): its command's value or why it"
       "failed. A notification; the progress reporters it made are done with it.")
  (args (id int) (result value))
  (effect local) (decide none) (answer sync) (wire notification)
  (rust none "a native command's handler returns")
  (dispatch (core invoke-ended "progress_invoke_ended" "(&mut self, invoke: InvokeId)"))
  (since 1))

(operation advise
  (doc "Put the runtime's advice `handler` on the command or function `name` (version 13,"
       "decisions 0060, 0185; Emacs's `advice-add`): `how` is one of nadvice's combinators,"
       "`depth` and `label` its properties.")
  (args (name symbol) (kind symbol) (how symbol) (handler int) (function (or symbol nil))
        (depth int) (label (or string nil)) (source (or string nil)))
  (returns bool)
  (effect local) (decide advise) (answer sync) (wire request)
  (rust none "a native package advises with a closure, ed-advise")
  (dispatch (core add-lisp-advice "lisp_advise"
                  "(&mut self, advice: LispAdvice) -> Result<(), WireError>"))
  (since 13))

(operation unadvise
  (doc "Take the runtime's advice `handler` back (version 13, Emacs's `advice-remove`)."
       "Answered whether it was there.")
  (args (handler int))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package takes advice back by its id, ed-unadvise")
  (dispatch (core remove-lisp-advice "lisp_unadvise" "(&mut self, handler: i64) -> bool"))
  (since 13))
