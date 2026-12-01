;; capability.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Capabilities"
       ""
       "One facade per capability of the broker (files, the network, programs, secrets, the"
       "trusted directories), never the broker whole nor the grants (spec/packages/api.md#R49),"
       "and the front end's services."))

(operation files
  (doc "The file system, through the broker's choke point (spec/packages/api.md#R49): every"
       "file a package reads, writes, lists or watches.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/capability.rs" "files")
        (signature "(&self) -> crate::fs::FileAccess")))

(operation ed-net
  (doc "The network, through the broker's choke point: fetches and connections made as a"
       "principal and held to its hosts (R49).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/capability.rs" "net")
        (signature "(&self) -> crate::net::NetAccess")))

(operation rpc-connect
  (doc "Open a JSON-RPC connection to `endpoint` speaking `framing`, woken through"
       "[`Ed::waker`] when something arrives (spec/packages/model.md#R66). A socket goes"
       "through the network's check; a child is one [`Ed::processes`] started with pipes.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/capability.rs" "rpc_connect")
        (signature "(&self, endpoint: crate::jsonrpc::Endpoint, framing: crate::jsonrpc::Framing) -> crate::jsonrpc::Rpc")))

(operation processes
  (doc "The process choke point (R49): programs started as the package's own principal,"
       "`Principal::Core(NAME)`, each held to the programs its manifest lists and the"
       "owner's trust. A copy starts programs under the same checks on any thread.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/capability.rs" "processes")
        (signature "(&self) -> &crate::ProcessAccess")))

(operation may-run
  (doc "Whether the package's principal `principal` may run `program` now, without"
       "starting anything.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/capability.rs" "may_run")
        (signature "(&self, principal: &crate::process::Principal, program: &str) -> bool")))

(operation secrets
  (doc "The owner's secrets (the Keychain in the app).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/capability.rs" "secrets")
        (signature "(&self) -> Arc<dyn crate::secrets::Secrets>")))

(operation trust
  (doc "The directories the owner trusts, to read (R49): whether one is, was declined,"
       "and how a path resolves. Trusting is the owner's ([`Ed::trusted_or_ask`]).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/capability.rs" "trust")
        (signature "(&self) -> &crate::Trust")))

(operation waker
  (doc "The way to wake the editor from another thread, once the front end gave one.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/capability.rs" "waker")
        (signature "(&self) -> Option<crate::BackgroundWaker>")))

(operation principal
  (doc "The principal of the request the code running now serves (API 30,"
       "spec/security/principals.md#R76): the owner with the proof of it (a front-end"
       "event's, his runtime's, or read again), a guarded package, remote control, nobody"
       "(`Principal::Unknown`), or edom by itself (`Principal::Core`) where the core calls a"
       "package with no request behind it (`BackgroundPoll`, `Waker`, a process's or a"
       "job's callback, a timer's `TrustChanged`). A package that keeps work to do later"
       "for whoever asked (a command that waits for trust) keeps this with the work and"
       "runs the work with [`Ed::run_command_as`] (spec/packages/api.md#R48).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/capability.rs" "principal")
        (signature "(&self) -> crate::principal::Principal")))

(operation spell-checker
  (doc "The spell checker, if the front end gave one.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "spell_checker")
        (signature "(&self) -> Option<Arc<dyn SpellChecker>>")))

(operation spell-checker-serial
  (doc "A number that changes each time a checker is given: what an earlier one said is"
       "not to be trusted after.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "spell_checker_serial")
        (signature "(&self) -> u64")))

(operation remote-control-holds
  (doc "Whether remote control opened `buffer` (`edom-ctl open`) and the owner has not yet"
       "run a command in it: a package starts nothing for it meanwhile (a language server,"
       "a project's environment), and does then, as for a file he opened (SEC-0104).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "remote_control_holds")
        (signature "(&self, buffer: BufferId) -> bool")))

(section
  (doc "# Capabilities: requests of a runtime"
       ""
       "What a Lisp runtime asks of the capability broker (docs/reference/protocol.md §7)."))

(operation access-refused
  (doc "A guard of the runtime refused `package` the `net` or `file` access `target`"
       "(version 5, SEC-0070): the owner is asked whether to grant it. A notification.")
  (args (package symbol) (kind symbol) (target string))
  (effect local) (decide none) (answer sync) (wire notification)
  (rust none "a native package is refused by the broker, which asks the owner itself")
  (dispatch (core ask-for-grant "ask_for_grant" "(&mut self, grant: Grant, who: String)"))
  (since 5))

(operation file
  (doc "A file the operating system refuses the sandboxed runtime, read, written, listed or"
       "deleted by the core for a guarded package under its `file` grants (version 20,"
       "SEC-0150).")
  (args (op symbol) (path path) (data (or string nil)))
  (returns value)
  (effect external) (decide none) (grants file) (answer async) (wire request)
  (rust none "a native package reaches files through Ed::files")
  (dispatch none "made by the host's file worker below the granted directory's handle, off the editor's thread (broker R68, R75, R80): no method of the core makes it")
  (since 20))

(operation net
  (doc "A page of the web fetched by the core for the asking principal under its `net`"
       "grants (version 24, SEC-0170). Answered `(URL CONTENT-TYPE BODY)`.")
  (args (url string))
  (returns value)
  (effect external) (decide none) (grants net) (answer async) (wire request)
  (rust none "a native package reaches the network through ed-net")
  (dispatch none "fetched by the host's thread through the broker's network principal, off the editor's thread (broker R79): no method of the core makes it")
  (since 24))
