# The package model

What every package is, whatever its language: the catalogue of the core's operations, the
export registry, the manifest, the runtimes, and the names of native packages. Decision
0177 gives the reasons, and [`docs/design/package-model.md`](../../design/package-model.md)
gives the design. The rules state the invariants; built so far are the catalogue as far as
step 5 takes it (R1 to R4 and R79, decision 0183), functions and return values (step 6,
decision 0184: R6, R7, R9, R12, R14, R16 and R17 for function cells), advice at the
registry (step 7, decision 0185: R10, R11, R13 and R18's advice), hooks and services in
every language (step 8, decision 0186: R15, R19, R80 to R84), one manifest (step 9,
decision 0187: R20, R21, as far as D7 says), the Lisp host through the generated layer
(step 10, decision 0189: R87, as far as D8 says) and the shared machinery (R28 on, decision
0179).

## 1. Scope

In scope: the catalogue and what is generated from it; the registry's cells, their owners,
names, calls, answers, advice and permissions; the manifest's fields and powers; where each
runtime runs and what it may call; features and their providers; how an app is assembled
from the core and package repositories; the shared machinery packages build on instead of
each writing its own (design §6).

Not in scope: the behaviour of each operation (its own spec file); the Rust package API's
structural rules (`spec/packages/api.md`); principals, chains and grants themselves
(`spec/security/principals.md`, `spec/security/grants-trust.md`); fetching, locking and
trusting Lisp packages (`spec/packages-system/packages.md`).

## 2. Terms

- **Catalogue**: the files `api/catalogue/GROUP.sexp`, each a list of `section` and
  `operation` forms in the protocol's s-expression subset plus `;` comments. A section is
  one `impl Ed` block of the Rust binding, headed by its doc.
- **Binding**: a generated interface to the catalogue: `Ed` in Rust, the protocol, the
  Racket encoders, the control Lisp stubs, the Elisp primitives, the reference, WIT.
- **Registry**: the core's table of names. A name has cells: function, value, face,
  service, segment, transient, input method.
- **Owner of a cell**: the principal that defined it: the core, a package, or an owner's
  init file. Not to be confused with **the owner**, the person whose edom it is.
- **Home**: where a cell's code runs: the core, a native package, a runtime's connection,
  a Wasm instance.
- **Answer**: how a cell or operation answers: `sync`, `async`, or (services) pushed.
- **Feature**: an Emacs `provide` name (`magit`); its **provider** is the package that
  holds it in a session.
- **Distribution**: a crate that names `edom-shell` and the native packages of one app.

## 3. Interface

Built with step 4 (decision 0182): `Manifest::provides(Feature)` with `Feature::new(NAME)`
and its `commands`, `keymaps`, `settings` and `hooks` (upstream, own) pairs, and
(decision 0197) its `functions`;
`Manifest::formerly(NAME)`, a native package's name before it was `edom-NAME`, taken by
`package-enable`, `package-disable`, `use-package` and `PACKAGE-KEY` settings for one
version with the note `OLD is now NEW; the old name works until the next version`;
`Editor::register_packages`, `Editor::feature_provider`, `Editor::package_current_name`;
`edom_dist::main!`; `edom-api`'s crate version `0.PACKAGE_API_VERSION.0` and
`links = "edom-api"`.

Built with step 6 (decision 0184): `Function::new(name, doc, source)` with `.effect(e)`,
`.owner_only()`, `.run(f)` (`f: Fn(&mut Ed, &[Value]) -> Result<Value, WireError>`);
`Ed::define_function(Function) -> Result<(), WireError>`; `Ed::call(name, args, then)`
(`then: FnOnce(&mut Ed, Result<Value, WireError>)`); `Ed::call_sync(name, args) ->
Result<Value, WireError>`; `Command::returns(f)` (a handler with a value);
`Editor::{define_function, define_lisp_function, remove_function, function_info,
function_names, call_function, call_function_sync, call_function_for_invoke,
take_function_calls, function_answered, lisp_functions_gone, last_command_value,
describe_function_page}`; `FunctionInfo { spec, owner, replaced, native }`,
`FunctionOwner::{Core, Native, Lisp}`, `Callers::{Any, Owner}`;
`RequestKind::CallFunction { name, owner, callers, evaluates }`; the grant `function`;
protocol 26's `define-function`, `call`, `invoke`'s `function`, `done`'s value,
`run-command`'s `(REV PROMPT VALUE)` and the query `fboundp`; the control Lisp's
`define-function` and `funcall`, and calls of names it does not define; elisp-lite's
`symbol-function` and `fboundp` falling back to the registry.

Built with step 7 (decision 0185): `Ed::advise(name, AdviceHow, f, AdviceProps) ->
Result<AdviceId, WireError>` (`f: Fn(&mut Ed, &Invocation, next) -> Result<Value,
WireError>`), `Ed::unadvise(AdviceId)`, `Ed::unadvise_named(name, label)`, and
`Ed::advise_command` deprecated until API 33 (removed in API 35, decision 0194); `AdviceHow`, `AdviceProps { depth, name }`,
`AdviceId`; `Editor::{advise, unadvise, unadvise_named, lisp_advise, lisp_unadvise,
advice_of, command_advice}`, `NativeAdvice`, `AdviceFn`, `AdviceInfo`, `AdviceAdder`,
`LispAdvice`'s `label` and `source`; `FunctionCall::advice`; `RequestKind::Advise { name,
owner, owner_only }`; the grant `advise` (`#:grants ((advise "NAME"))`); protocol 27's
`advise` `label` and `source`, and a function invoke's `advice`; Elisp's `advice-add` on a
name Elisp does not define, sent to the core.

Built with step 8 (decision 0186): `Hook`'s `DOC`, `ARGS`, `OWNER_ONLY` and `type Args:
HookArgs` (`ToValue`, `HookArgs`); `Ed::define_hook::<E>()`; `Ed::run_hook::<E>(&args,
call)`; `Editor::{define_native_hook, define_lisp_hook, hook_owner, run_defined_hook,
lisp_run_hook, lisp_provide_service, lisp_service_set}`, `HookSpec`, `DefinedHook`,
`EventInfo::owner_only`; `RequestKind::{Subscribe, RunHook, Provide}`; the grants `hook` and
`service`; protocol 28's `define-hook`, `run-hook`, `provide-service`, `service-set` and the
query `hookp`; the control Lisp's `define-hook`, `run-hooks`, `run-hook-with-args`,
`provide-service` and `service-set`; Elisp's `add-hook` and `remove-hook` of a hook the core
runs, sent to the core.

Built with step 9 (decision 0187): `Power` (`Ask`, `Grant`, `File`, `FileSetting`,
`NetSetting`) with `Power::{process, file, file_setting, net, net_setting, function,
advise, hook, service, command, page, parse, parse_list, written, describe, declared}` and
`Access::{Read, Write}`; `Manifest::powers` and `Manifest::power(Power)` in place of
`programs`, `program_paths`, `hosts` and `paths`; `Held` and `FileAccess::held_by`,
`NetAccess::held_by`; `Ed::files` and `Ed::net` returning copies held to the package whose
code runs; `Editor::{native_package_now, package_held, package_manifest}`;
`Grants::{set_built, clear_built, built_allows}`; `PackageInfo::powers` and
`list-packages`' `powers:` line; `define-package`'s `#:powers` and `#:exports`, an Elisp
library's `Edom-Powers:` header and `;;;###autoload` cookies, `package-recipes`' powers;
`EDOM_POWER_LOG`, a file every power a native package used or was refused is written to,
once each (a diagnostic for writing a manifest).

To come with each later step of the migration (design §7). Planned: `api-info`;
`RequestKind::Redefine`.

### 3.1 Shared machinery (built)

- **Background jobs** (`edom_api::job`, S1): `Ed::spawn_job(Job, work, then) ->
  Result<JobId, WireError>` with `work: FnOnce(&JobCtx) -> T + Send` and
  `then: FnOnce(&mut Ed, T) + Send`; `Job::new(name)`, `.progress(message)`,
  `.progress_range(message, (lo, hi))`; `JobCtx::{id, token, is_cancelled, reporter, post,
  poster}`; `Poster::post`; `Ed::run_soon(f)`; `Ed::job_poster() -> (Poster, CancelToken)`;
  `Ed::cancel_job(id) -> bool`; `Ed::job_running(id) -> bool`. Lisp needs none of it:
  its runtimes have threads.
- **Bounded runs** (`edom_api::process`, S2): `Run::new(ProcessCommand)` with `.limit(bytes)`
  (default `DEFAULT_RUN_LIMIT`, 16 MiB), `.deadline(d)`, `.deadline_opt(d)`, `.token(t)`;
  `ProcessAccess::run_bounded(&Run, &Principal) -> Result<RunOutput, ProcessError>`,
  `ProcessAccess::run_streamed(&Run, &Principal, each)`, `read_bounded(Child, &Run, each)`;
  `RunOutput { code, stdout, stderr, truncated, timed_out, cancelled, read_error }` with
  `ok()` and `stdout_text()`; `Watchdog::start(handle, deadline)`,
  `Watchdog::start_checking(handle, deadline, every, check)`, `Watchdog::finish() -> Fired
  { timed_out, checked }`. The Lisp shape (`call-process` with a limit and a timeout,
  answering later) comes with the catalogue (step 5).
- **Package state** (S13): `Ed::package_state_or_default::<T: Default>() -> &mut T`.
- **display-buffer** (S6): `Ed::display_buffer(buffer, &DisplayAction) -> Result<WindowId,
  WireError>`; `DisplayAction::new()` with `.from(window)`, `.side(Direction)`,
  `.share(f64)`, `.cells(n)`, `.no_reuse()`, `.select(bool)` (fields `from`, `side`,
  `size: Option<DisplaySize::{Share, Cells}>`, `reuse: Reuse::{Workspace, Never}`,
  `select`); `Ed::fit_window_unless_resized(window, bounds) -> bool`. The Lisp shape is
  `display-buffer` with an action alist (`display-buffer-alist` as a setting), with the
  catalogue.
- **Ranges and diagnostics** (S5, `edom_api::diagnostics`): `Ed::replace_ranges_of(buffer,
  owner, Vec<RangeSpec { start, end, face, value }>)` (`RangeSpec::face(start, end,
  face)`); `Diagnostic { start, end, severity: Severity::{Error, Warning, Info, Hint},
  message }`; `Ed::set_diagnostics(buffer, owner, Vec<Diagnostic>)`,
  `clear_diagnostics(buffer, owner)`, `diagnostics_of(buffer, owner)`,
  `diagnostic_counts(buffer, owner) -> (errors, warnings)`, `next_diagnostic(buffer, owner,
  pos, forward)`. flymake's names (`flymake-make-diagnostic`, a report function) are the
  Lisp shape, with the catalogue.
- **Process buffers** (S3, `edom_api::compile`): `Compile::new(name, command, principal)`
  with fields `streams: Streams::{Merged, OutputThenError}`, `cap` (characters,
  `DEFAULT_COMPILE_CAP` = 4 Mi), `deadline`, `progress`, `show`;
  `Ed::compilation_start(Compile, after, then) -> Result<JobId, WireError>` with
  `after: FnOnce(&CompileEnd) -> T` on the job's thread and `then: FnOnce(&mut Ed,
  CompileEnd, T)`; `CompileEnd { code, timed_out, cancelled, failed }`;
  `compilation_kill(name)`, `compilation_running(name)`, `compilation_output(name)`,
  `compilation_buffer(name)`, `compilation_show(name)`. The Lisp shape is
  `compilation-start` and `async-shell-command`, with the catalogue.
- **Taking edits back** (S10, part): `TextSnapshot { text, modified }`,
  `Ed::text_snapshot(buffer)`, `Ed::restore_text(buffer, &TextSnapshot, source)`,
  `Ed::replace_buffer_contents(buffer, text, source) -> Result<bool, WireError>` (Emacs's
  `replace-buffer-contents`). The edit group across buffers as one undo step is not built.
- **next-error** (S4): `Location { place: Option<Place::{File { path, line }, Buffer {
  buffer, pos }}>, severity, message }`; `Ed::set_locations(owner, Vec<Location>)`,
  `clear_locations`, `has_locations`, `locations`, `set_location_at(owner, n)`,
  `next_location(owner, forward) -> Option<(usize, Location)>`,
  `visit_location(&Location)`. Commands of the core: `next-error` (`M-g n`, `M-g M-n`),
  `previous-error` (`M-g p`, `M-g M-p`), `first-error`, all `local`. The Lisp shape,
  `next-error-function` as pushed data (`next-error-set-locations`), comes with the
  catalogue.

- **Completion at point** (S12, `edom_api::completion`): `Ed::add_completion_function(name,
  complete, cancel, exit)` with `complete: fn(&mut Ed, BufferId, CompletionTrigger::{Idle(delay),
  Now}) -> Result<CompletionReply::{None, Now(Completion), Later}, WireError>`, `cancel:
  Option<fn(&mut Ed)>`, `exit: Option<fn(&mut Ed, CompletionExit { buffer, candidate, start,
  end })>`; `Completion::new(buffer, start, Vec<CompletionCandidate>, history)`;
  `CompletionCandidate::new(label)` with `.filter(..)`, `.insert(..)`, `.kind(..)`,
  `.annotation(..)`; `Ed::completion_offer(function, Completion)`, `completion_session() ->
  Option<&CompletionSession>` (`buffer`, `start`, `selected`, `labels()`, `function()`),
  `completion_abort()`; `Editor::set_completion_idle_delay(d)` (default
  `COMPLETION_IDLE_DELAY`, 0.2 s; `COMPLETION_MINIMUM_PREFIX` = 2). Commands of the core:
  `completion-at-point` (`C-M-i`, `external`) and, in the layer `completion` (precedence
  evil's states + 50), `company-select-next` (`C-n`, `M-n`), `company-select-previous`
  (`C-p`, `M-p`), `company-abort` (`C-g`), all `local`, and `company-complete-selection`
  (`RET`, `TAB`, `reversible`). The input method's candidates share the popup only (its keys
  are its own). The Lisp shape is `completion-at-point-functions` and a capf's
  `(START END COLLECTION . PROPS)`, with the catalogue.
- **HTML as faced text** (`edom_api::shr`, Emacs's shr): `shr::render(html, &mut impl
  Tags) -> Rendered<T> { text, faces, targets }` with `target_at(pos)`, `target_run(pos)`;
  `Tags { type Target; fn tag(&mut self, &Element) -> Option<Mark<Target>>; fn url(&mut self,
  href) -> Target }` (the counterpart of `shr-external-rendering-functions`);
  `Element::{name, attr, has_class, text, find}`; `Mark::new(target, face)`,
  `.inner(Inner::{Keep, Replace, Fill})`; `Links` (link targets only, as `href`s);
  `opens(href)`, `unescape(s)`; faces `face::{HEADING, CODE, LINK}` (`heading`, `string`,
  `function`). helia's reader is its user; the Lisp shape (`shr-insert-document`,
  `libxml-parse-html-region`) comes with elisp-lite.

## 4. Behaviour

### The catalogue

- **R1.** Every operation of the core that a package may use MUST be defined once, in the
  catalogue, with its name, arguments, return type, effect class, `RequestKind`, answer and
  wire form.
- **R2.** The bindings MUST be generated from the catalogue, and committed; a test MUST
  fail when a committed generated file differs from what the catalogue gives.
- **R3.** Every public method of `Ed` MUST be either generated or named by an operation's
  `hand` field, with the catalogue's signature.
- **R4.** An operation MUST exist in every binding unless its `bindings` field leaves that
  binding out with a reason.
- **R5.** Positions MUST be 0-based in the catalogue, on the wire and in Rust, and 1-based in
  the control Lisp and Elisp stubs, converted by the stubs alone.
- **R79.** Generating a binding MUST NOT change the wire: the core and the Racket runtime
  MUST write every query and every operation of an `ops` batch byte for byte as
  `protocol/tests/golden/operations.txt` holds them, a file no test rewrites; a change to it
  is a change of the protocol and its version.
- **R87.** Every request and notification an out-of-process runtime sends MUST be an
  operation of the catalogue that says how it reaches the core: the bindings of
  `edom_api::host::dispatch` that serve it (the core's method or `Ed`'s, generated, or one
  written by hand), or why none does. A runtime's host MUST reach the core for what a
  request asks only through those bindings, inside the principal and chain the request is
  made for, so that the core decides a Lisp request as it decides a native package's call
  of the same method; it MAY call the core itself only to learn for whom and whether it
  serves a request and for the core's side of the protocol, each such method listed with
  its reason.
- **R88.** *The catalogue as data.* The query `api-info` (protocol 29) MUST answer, from
  the catalogue and generated from it, the protocol version, the oldest one the core
  accepts, the largest frame, the catalogue's type names, and every operation a runtime
  reaches over the wire (each query, operation of a batch, request and notification; none
  that only Rust calls), each with its name, group, wire kind, arguments with their types,
  return type, effect class, the check that decides it, the kinds of grant a guarded
  principal needs (the operation's `(grants ..)`, else what its `decide` implies), how it
  answers, its version and its doc. It MUST be answered to every principal alike, guarded
  packages and `(unknown)` included, and on a buffer holding a secret: it is the
  interface, the same for every edom of the version, and reads nothing of the owner's.

### The registry

- **R6.** Every cell MUST have an owner, a home, a signature in the catalogue's types, and
  an answer. Disabling a package MUST take back every cell it owns.
- **R7.** A name's cell MUST have one owner. A second definition by another package MUST
  be refused with a message naming the owner. The owner's init files MAY redefine any cell;
  the redefinition is his, and disabling the first definer does not take it away.
- **R8.** A Rust or control Lisp package MUST define only names that start with its own name
  and a dash, or names its manifest lists for the feature it provides (R22): its commands,
  keymaps, settings, hooks and functions (`Feature::functions`, a control Lisp
  `#:provides` entry's `#:functions`, decision 0197).
- **R9.** A command MUST be a function cell, and running it MUST return its value to the
  caller, in every language.
- **R10.** A call through the registry MUST run the cell's advice, whatever the languages of
  caller, callee and advice, Rust to Rust included.
- **R80.** A hook a package defines (`Ed::define_hook`, the control Lisp's `define-hook`)
  MUST be a hook every language hears: describe-variable lists it, and the functions the
  control Lisp and Elisp add to it (`add-hook`) MUST run on each of its runs with what the
  run carries as values, in the order of its `ARGS`. A hook a package defines MUST have one
  owner, and its name MUST NOT be one of edom's own. Elisp's `add-hook` of a hook the core
  runs MUST add the function there: a normal hook's (`-hook`) called with no arguments, an
  abnormal one's with the hook's.
- **R81.** The control Lisp's `run-hooks` and `run-hook-with-args` MUST run the hook's
  functions in every runtime, as a run of the hook (with its depth bound), once the code
  that ran it is done.
- **R11.** Advice MUST support every nadvice combinator (`:around`, `:before`, `:after`,
  `:override`, `:before-while`, `:before-until`, `:after-while`, `:after-until`,
  `:filter-args`, `:filter-return`) with `depth` and `name`, in every language.

### Input never blocks

- **R12.** No code on the editor's thread MAY wait for a runtime. A `sync` cell MUST be
  implemented and advised only by the core, native packages or Wasm within its fuel.
- **R13.** Lisp advice on a `sync` cell MUST be refused, with a message that names the
  reason.
- **R14.** `Ed::call_sync` of an `async` cell MUST fail with `not-sync`. A continuation
  given to `Ed::call` MUST run on the editor's thread.
- **R15.** A service the core asks while drawing or dispatching a key MUST be `sync` or
  pushed. A provider in a runtime MUST answer such a service only by pushed data: a Lisp
  function offered for one MUST be refused with `not-sync`, and pushed data MUST be checked
  against the service's type and bounded before the core keeps it.
- **R82.** A service answered later from Lisp (`annotate`) MUST NOT make the editor's thread
  wait: the core MUST draw without the answer, ask the runtime once for each candidate of
  the open prompt, keep the answer for the prompt and draw again when it comes.

### Permissions

- **R16.** A call MUST run the callee in the caller's chain with the cell's owner added, held
  to what every link may do (SEC-0167).
- **R17.** The owner's functions MUST run for another principal only with a `function`
  grant; an evaluating function never.
- **R18.** A package MUST advise or redefine another owner's cell only with an `advise`
  grant naming the cell, which only the owner gives; what only the owner's code may run (a
  cell for the owner's callers, an evaluating command) MUST NOT be advised by guarded code,
  granted or not. Advice MUST run as its adder, added to the chain of the call.
- **R19.** Only a hook's owner and the owner's code MAY run the hook; no grant lets another
  principal run it.
- **R83.** A guarded principal MUST add a function only to its own hooks, the core's (its
  events and modes' hooks), and another principal's with a `hook` grant naming it; it MUST
  answer a service (later or pushed) only with a `service` grant naming it. A hook's
  function MUST run as the principal that added it.
- **R84.** A hook only the owner's code hears (`OWNER_ONLY`, `#:owner-only? #t`, the core's
  `trust-declined-functions` and `tramp-cleanup-connection-hook`) MUST NOT be heard by any
  guarded principal, granted or not.

### The manifest

- **R20.** Every package, in every language, MUST have one manifest of the same fields, read
  before any of its code runs; its powers are the author's, and the owner's trust grants
  them.
- **R21.** Every power a manifest names MUST be enforced at its choke point, for native
  packages too (hosts and paths included). `use-package`'s `#:grants` MUST only narrow a
  manifest's powers, except for a package whose manifest names none.
- **R85.** A native package MUST be `Principal::Package(NAME)` where its code acts on the
  registry and the broker, with its manifest's powers as grants the build makes while it is
  enabled: its code (its `enable`, commands, functions, hooks, services, setting handlers,
  jobs) calls another principal's function, advises another's command or function, hears
  another package's hook or one only the owner's code hears, and answers a service of the
  core's, only as a power names it (`(function "N")`, `(advise "N")`, `(hook "N")`,
  `(service "N")`); its own, and the hooks and services named after a package its manifest
  depends on, need none; a declared power over what only the owner's code may do is
  honoured (the owner built the package in). It reads and writes files, connects to
  sockets, and reaches hosts only as its file and network powers say: a host and the names
  under it, or the server the owner's value of a setting it names (`(net #:setting "S")`)
  is; a file at or below a path, read or written (`(file "D" read)`), or the one a setting
  names. A refusal MUST name the power it lacks. A program the owner's value of one of its
  `Program` settings names (decision 0101) MUST be runnable as if its manifest declared it;
  a value from anyone else MUST NOT widen what it runs.
- **R86.** *A run stopped ends as in a terminal.* Where R33 and R34 say a bounded run or a
  watchdog kills its program, it MUST end it as `spec/platform/processes.md#R84` ends a
  dropped child (`ProcessHandle::end`): `SIGTERM` to the group the program leads, then
  `SIGKILL` to the group and the program if it has not been reaped within 2 s; and the run
  MUST return only once the program has ended. A `SIGKILL` first leaves `.git/index.lock`
  behind when a `git commit -a` waiting in its pre-commit hook, a `git apply --cached` or
  a `git rebase` step is cancelled or runs past its deadline, and every git after it fails
  with `Another git process seems to be running` until the owner removes the file by
  hand. (Decision 0188.)

### Names and features

- **R22.** A native package outside the core MUST be named `edom-NAME` in the registry, as a
  principal, as its crate and repository, in `use-package` and `package-enable`, and as its
  settings' prefix.
- **R23.** A feature MUST have at most one provider in a session. Loading a second provider
  MUST be refused, loading nothing of it, with a message that says which package holds the
  feature and how to disable it.
- **R24.** A feature's names (commands, keymaps, and the upstream settings and hooks the
  manifest maps) MUST exist only while their package holds the feature; an upstream setting
  or hook name MUST then be an alias of the package's own cell.

### Runtimes and assembly

- **R25.** A runtime other than the owner's MUST run confined by the operating system and
  hold one principal per connection; a runtime of another language MUST NOT run as the
  owner.
- **R26.** An app MUST be the core plus the native packages its distribution names; the core
  MUST register them in the order of their manifests' `depends`, and a package whose
  dependency is not in the build MUST be listed with that error and not enabled.
- **R27.** One build MUST NOT link two versions of `edom-api`.
- **R89.** *Other languages.* A package whose manifest names a program as its runtime
  (`#:runtime (program FILE ARG ...)`, packages-system R122) MUST run in a runtime of its
  own, the program started under Seatbelt as broker R89 says and connected by its
  standard input, its every request `Principal::Package(NAME)`'s and held to its
  manifest's powers and its chain as a sandboxed Lisp package's are (principals R73); it
  MUST NOT run in the owner's runtime, in the shared sandbox, or as another package's
  library, and no `approve-library` changes that.

### Shared machinery

- **R28.** `Ed::spawn_job` MUST run its work on a thread other than the editor's and its
  `then`, with the work's value, on the editor's thread at a later
  `Editor::poll_background`. What the work posts (`JobCtx::post`, a `Poster` from it) MUST
  run on the editor's thread in the order posted, before the job's `then`.
- **R29.** `Ed::run_soon` MUST NOT run its closure before the caller returns; it runs at the
  next poll.
- **R30.** A job, a `run_soon` closure and a `job_poster` MUST belong to the package whose
  code made them (its `enable`, hook, service or setting handler, else the innermost native
  command of that package running then), and run as that package's code. Once the package
  is disabled, nothing of them MUST run, and their tokens MUST be cancelled.
- **R31.** `Ed::cancel_job` MUST cancel the job's token and leave its `then` to run with
  what the work returns; a job whose `then` has run is no longer running.
- **R32.** A bounded run MUST keep at most its limit of standard output and report the exit
  status, the start of standard error, and whether it was truncated, timed out or
  cancelled; it MUST fail only when the program could not be started.
- **R33.** At the first byte of standard output past its limit, a bounded run MUST kill the
  program and mark the output truncated; output of exactly the limit is not truncated.
- **R34.** A bounded run MUST kill the program once its deadline has passed or its token is
  cancelled, and say which. A watchdog MUST kill its child at the deadline, or as soon as
  its check says so, and end with the run.
- **R35.** A streamed run MUST hand what the program prints to its function in order and
  keep none of it; the limit does not apply.
- **R36.** `Ed::package_state_or_default::<T>()` MUST return the running package's state of
  type `T`, made with `T::default()` first when there is none, recorded against the
  package as `set_package_state` records it.
- **R37.** `Ed::display_buffer` MUST show the buffer in a window of the starting window's
  workspace that shows it already, unless the action reuses none; else in a window split
  off the starting window on the action's side (a `cells` size taking at most half of
  it); else in the other window `pop-to-buffer` would take. It MUST select the window
  only when the action says, and return it.
- **R38.** `Ed::fit_window_unless_resized` MUST fit the window along its split's axis
  within the bounds given, and MUST NOT fit a window again whose size along that axis
  changed since it fitted it (the owner resized it).
- **R39.** `Ed::replace_ranges_of` MUST leave the owner's ranges of the buffer exactly the
  ones given: one already there with the same start, end, face and value MUST stay as it
  is (its id kept), and no other owner's range MAY change.
- **R40.** `Ed::set_diagnostics` MUST make the owner's diagnostics ranges drawn with their
  severity's face (`error`, `warning`, `info`, `hint`) and valued `(SEVERITY MESSAGE)`, and
  count their errors and warnings for `diagnostic_counts`; `clear_diagnostics` takes both
  away. `diagnostics_of` MUST read them where edits have moved them, in order of position.
- **R41.** `Ed::next_diagnostic` MUST give the owner's first diagnostic starting after the
  position (forward) or its last starting before it, wrapping to the first or the last.
- **R42.** `Ed::set_locations` MUST replace the owner's location list, put its position
  before the first, and make it the list `next-error`, `previous-error` and `first-error`
  use in a buffer with no diagnostics; `clear_locations` takes it away.
- **R43.** Moving through a location list MUST visit only its errors when it has any, and
  every location otherwise, in order, without wrapping: past the last (or before the
  first) nothing moves and `next-error` fails with "No more errors".
- **R45.** `Ed::compilation_start` MUST run the program as a job of the starting package,
  keep what it prints (standard output and error as they come for merged streams;
  standard output as it comes and then the start of standard error otherwise) and add it
  to the read-only buffer of the run's name while that buffer exists; when it ends, run
  `after` with how it ended on the job's thread and `then` with both on the editor's.
- **R46.** A process buffer MUST keep at most its cap of characters, the last; decode the
  output as UTF-8 keeping back a character split between reads; and write `\r\n` as `\n`.
- **R47.** A new run of a name MUST stop the run before (its program killed): nothing more
  of the old run MAY reach the buffer, and its `then` MUST NOT run.
- **R48.** A run that does not make its buffer MUST keep its output all the same, and
  `compilation_show` MUST make the buffer (read-only, in the current workspace) with what
  was kept.
- **R49.** `Ed::restore_text` MUST put back the text a `text_snapshot` kept, as one
  transaction replacing only the part between the common prefix and suffix, and mark the
  buffer unmodified when it was unmodified then; `replace_buffer_contents` replaces so and
  says whether anything changed.
- **R44.** Visiting a location MUST open a file place that is a file here as `find-file`
  does with point at the start of its line, put point at a buffer place, and say the
  location's message. `next-error` in a buffer with diagnostics MUST move to the nearest
  one after point (before, for `previous-error`), wrapping, and say its message.
- **R50.** A section buffer written again MUST put point on the section it was on, as far
  into it as before and at most on its last line, when its key is still there
  (`Rendered::anchor`, `line_of_anchor`); what a line stands for is its section's thing and
  those of the sections around it, innermost first.
- **R51.** The section motions MUST go to the next heading after point's line (or the last
  before it) that is a stop, and the sibling motions to the next (or previous) stop with
  the same parent.
- **R52.** A fold on a line MUST act on the section the line is in, or the nearest one
  around it with something to fold; cycling MUST open every section when any is folded and
  else fold every section that is not at the top; folds made by hand MUST be kept by key
  across refreshes.
- **R53.** The core's section faces MUST be `section-heading` and `shadow`, and transient's
  `transient-key` and `transient-value`; a package's section faces are its own (vc's
  `vc-section-heading`, `vc-dim`, `vc-hash`, `vc-bookmark`).
- **R54.** A tabulated list's row MUST be its padding with its tag, then each cell on one
  line, cut to its column's width with `…` (unless the column does not truncate) and
  padded to it, then the column's `pad_right` spaces; the last cell neither cut nor padded.
  The column names, when shown, are written the same way.
- **R55.** A tabulated list's rows MUST keep the rows of a group together, groups in the
  order they first come in, and within them be in the order of the sort key's column (or
  the default column, or as given), stable; a reversed key reverses that order.
- **R56.** `tabulated_list_print` MUST keep the buffer's sort key when the new list has
  none and its folds, and put point on the first row, on the same line, or on the same
  entry's row; `tabulated_list_get_id` MUST give the id of the entry on point's line.
- **R57.** `tabulated_list_sort` MUST sort by the column point is in (the first left of
  the table), reversed when the list is sorted by that column already and not reversed,
  and refuse a column that does not sort.
- **R58.** File-local variables MUST be read from the first line's `-*- ... -*-` (the
  second's after `#!`), a mode's name alone or `NAME: VALUE` pairs, and from a
  `Local Variables:` block in the last 3000 characters after the last form feed, each line
  without the block's prefix and suffix, to `End:`; values are Lisp data, not evaluated;
  the block's come after the first line's.
- **R59.** `edit_as_text` MUST forget the buffer's undo, make it writable, turn the view's
  layers off and the editing layers on, put evil in normal (or insert) state and say its
  message; a buffer edited already is refused.
- **R60.** `edit_as_text_end` MUST undo R59: editing layers off, view layers on,
  read-only, undo forgotten, evil in normal state.
- **R61.** No crate outside `packages/` (the core, the engine, the shell and the other
  crates of the edom repository) MUST name in its code a package's command, setting,
  face, mode, layer or other exported name, or a type named for the package;
  remote-control is the core's.
- **R62.** The edits an `edit_group` makes MUST be one undo step in each buffer they are
  in.
- **R63.** When an `edit_group` fails, every buffer it changed MUST get back the text it
  had before the group's first edit of it, and its unmodified state if it had it, the last
  changed first, and the failure MUST be passed on.
- **R64.** A face MAY set an underline (a line, a wave or dots) and its colour; a range in
  such a face MUST be underlined so, a wave drawn as the theme's `spell-underline` says.
- **R65.** Turning the core's remote-control server on or off and handing it its grants
  MUST be reachable only through `edom_api::remote_control`, which no package but
  remote-control uses; `Ed` MUST NOT carry them.
- **R66.** `rpc_connect` MUST open a JSON-RPC 2.0 connection to a Unix socket (connected
  only if it is the owner's, spec/security/broker.md R9) or to a piped child's standard
  streams, framed by `Content-Length` headers or one value per line, and return at once;
  what is sent before a socket is connected MUST be sent once it is. Ids MUST be the
  connection's own, from 1, and an answer MUST be taken only for a request of that
  connection still waiting: one never made, cancelled, timed out or not yet sent MUST be
  dropped.
- **R67.** A request MUST be answered once: with its result; `Remote` with the error
  object's code and message; `Timeout` when no answer came within its timeout; and, when
  the connection ends, `Closed` for every request still waiting, before the close, or
  `Unreachable` when no connection was made (nothing was sent, so a fallback is safe). A
  request made after the end MUST be answered at once the same way.
- **R68.** `request_later` MUST send its request only after its delay, and not at all when
  the connection's next `request_later` or a `cancel` of it comes first; its timeout runs
  from when it is sent.
- **R69.** A message with a string `method` MUST be delivered as a request from the server
  (an id, answered with `respond` or `respond_error`) or a notification (no or a null id);
  one without, as an answer if its id is an unsigned integer; anything else MUST be
  ignored.
- **R70.** A connection's messages read and not yet taken MUST be at most 1024 and 64 MiB
  of bodies; at either bound its reader MUST stop reading until some are taken, dropping
  nothing, and give up when the connection is closed. Timeouts and the close are not
  bounded.
- **R71.** A message longer than 64 MiB MUST end the connection unparsed. Under
  `Content-Length` a body that is not JSON MUST end it; under lines a line that is not JSON
  MUST be skipped. A child's close MUST give its reason, then ` (exit status N)` when it
  exited with code N, and the last 16 KiB of its standard error.
- **R72.** The completion functions MUST be asked in the order they were added, the first
  that does not answer `None` being the one: with `Idle` and the idle delay after a
  command (or a batch outside one) that typed one word character (alphanumeric or `_`)
  right before point in the same buffer, outside evil's normal state, with at least
  `COMPLETION_MINIMUM_PREFIX` word characters before point, after the packages'
  post-command work; with `Now` by `completion-at-point`, whose error is the function's. A
  function MUST go when its package is disabled.
- **R73.** After a command or batch that did not type a word character so, every function's
  `cancel` MUST be called.
- **R74.** An offer (a `Now` answer or `completion_offer`) MUST be dropped unless its buffer
  is current, point is not before its start and it has candidates; otherwise it MUST replace
  any session: the candidates whose filter matches the text from its start to point,
  ranked by the core's matcher with the owner's picks of its history first within a tier,
  shown in the popup at its start with the first (or the one selected, while still there)
  selected, and the `completion` layer on in its buffer.
- **R75.** After each command and batch the session MUST be narrowed again, and closed
  (popup gone, layer off) when point is before its start or in another buffer, when nothing
  matches, when the one match's text equals what is typed (ignoring case), by
  `company-abort`, when its buffer goes and when its function goes.
- **R76.** `company-select-next` and `-previous` MUST move the selection, wrapping round.
  `company-complete-selection` MUST close the session, replace the text from its start to
  point with the selected candidate's text in one transaction, record its label as a pick
  of the session's history, and then call the offering function's `exit` with the
  candidate's index and the extent of its text.
- **R77.** `shr::render` MUST give the text of the HTML with blocks on lines of their own,
  a blank line around paragraphs, headings, `pre`, `blockquote`, lists and tables, list
  items after `• ` (`N. ` in an `ol`) indented two spaces for each list they are nested in
  past the first, `br` as a newline, `hr` as a rule on its own line, images as `[ALT]`
  (nothing without an `alt`), whitespace collapsed outside `pre` and kept inside, character
  references decoded (an unknown one kept as written), and scripts, styles, comments,
  declarations, `svg` and `template` left out; no newline at the end. `h1` to `h6` MUST be
  in `heading`, `code` and `pre` in `string`, over any face of a mark.
- **R78.** Each element that can hold text MUST be offered to the caller's `Tags::tag`; an
  `a` it does not mark MUST become a target (`Tags::url`, face `function`) only when its
  `href` starts `http://`, `https://` or `mailto:`, ignoring case. A mark's target MUST
  cover the element's text: with `Keep` beside the targets inside, with `Replace` instead of
  those wholly inside, with `Fill` only where no target inside is.

## 5. State and persistence

The registry is in memory. A setting value set for an upstream name before its provider
loads is kept by name with the package settings (`spec/packages/api.md#R25`). Nothing new
is written to disk.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `package` | `NAME is already PACKAGE's` | R7 |
| `package` | `FEATURE is provided by PACKAGE. To use OTHER instead, add (use-package PACKAGE #:disabled #t) to your init.` | R23 |
| `package` | `NAME needs DEP, which is not in this build` | R26 |
| `not-sync` | `NAME answers later; call it with a continuation` | R14 |
| `not-granted` | `PRINCIPAL may not call NAME, a function of OWNER's: the owner has not allowed it (a function grant)` | R17 |
| `effect-denied` | `PRINCIPAL may not call NAME: only the owner's code calls it` | R17 |
| `unknown-function` | `no function NAME` | a call of a name with no function cell |
| `not-sync` | `NAME answers at once on the editor's thread, which never waits for Lisp: advise the command that calls it instead` | R13 |
| `not-sync` | `NAME runs in a Lisp runtime, which native advice would wait for on the editor's thread: advise it from Lisp` | R12 |
| `not-allowed` | `PRINCIPAL may advise only its own commands and functions: NAME is OWNER's, and the owner has not allowed it (an advise grant)` | R18 |
| `not-allowed` | `PRINCIPAL may not advise NAME: only the owner's code runs it` | R18 |
| `effect-denied` | `NAME runs in another Lisp runtime than this advice, which would not run there` | D5 |
| `package` | `NAME is edom's own hook`; `NAME is already OWNER's` | R80 |
| `not-allowed` | `PRINCIPAL may hear only its own hooks and the core's: NAME is OWNER's, and the owner has not allowed it (a hook grant)` | R83 |
| `not-allowed` | `PRINCIPAL may not hear NAME: only the owner's code hears it` | R84 |
| `not-allowed` | `PRINCIPAL may run only its own hooks: NAME is OWNER's` | R19 |
| `not-granted` | `PRINCIPAL may not answer the service NAME: the owner has not allowed it (a service grant)` | R83 |
| `not-sync` | `NAME is asked while drawing or dispatching a key, which never waits for Lisp: push its answers with service-set` | R15 |

## 7. Security

Calls, advice, redefinition and hooks are decided by `Editor::decide` under the chain rules
(R16 to R19). Native packages are held to their manifests (R21) but are not confined at run
time; only the owner's distribution builds them in.

## 8. Performance

- **P1.** A call through the registry from Rust to a `sync` cell with no advice MUST cost no
  more than a map lookup and the call. To be measured when step 6 lands.

## 9. Conformance

R1 to R4 and R79 came with step 5 (decision 0183), as far as D3 says. R6, R7, R9, R14, R16
and R17 came with step 6 (decision 0184), as far as D4 says. R10, R11, R13 and R18's
advice came with step 7 (decision 0185), as far as D5 says. R15, R19 and R80 to R84 came
with step 8 (decision 0186), as far as D6 says. R20, R21 and R85 came with step 9 (decision
0187), as far as D7 says. R87 came with step 10 (decision 0189), as far as D8 says. R88, R89 and R25 came with step 14 (decision 0193). R5, R8, R12's Wasm, R18's redefinition and P1 are unchecked: each migration step brings the tests of the rules it
builds. R22 to R24, R26 and R27 came with step 4 (decision 0182): R22's former names and
R24's setting aliases by the tests below (a feature's hooks are mapped by no package yet,
and `(require 'magit)` from Elisp is not yet refused, D2); R27 by Cargo itself (`links`).

| Rule | Test |
|---|---|
| R1 | `tools/catalogue/src/tests.rs::an_operation_says_everything_rule_one_asks` |
| R2 | `tools/catalogue/src/tests.rs::generated_files_are_current` |
| R3 | `tools/catalogue/src/tests.rs::every_method_of_ed_is_generated_or_named_by_an_operation`, `::the_conformance_check_sees_a_method_the_catalogue_does_not_name` |
| R4 | `tools/catalogue/src/tests.rs::every_operation_is_in_every_binding_it_does_not_leave_out` |
| R6 | `core/tests/functions.rs::a_disabled_lisp_package_takes_its_functions_with_it`, `packages/api/tests/functions.rs::a_disabled_packages_functions_go_with_it` |
| R7 | `core/tests/functions.rs::a_name_has_one_owner_and_the_owners_init_redefines_any`, `packages/api/tests/functions.rs::a_second_package_may_not_take_a_functions_name` |
| R9 | `core/tests/functions.rs::a_native_command_returns_its_value`, `tests/integration/tests/functions.rs::run_command_answers_the_commands_value`, `lisp-host/src/host.rs::run_command_answers_the_value_and_an_older_runtime_the_old_reply` |
| R10 | `packages/api/tests/advice.rs::native_advice_runs_on_a_command_run_inside_another`, `core/tests/advice.rs::a_call_of_a_lisp_function_names_its_lisp_advice`, `tests/integration/tests/advice.rs::a_lisp_functions_advice_runs_whoever_calls_it`, `::lisp_advice_is_outside_native_advice_on_a_native_command_and_one_undo_step_with_it` |
| R11 | `packages/api/tests/advice.rs::every_combinator_composes_as_nadvice_does`, `::advice_is_ordered_by_depth_then_newest_and_a_name_replaces_its_piece`, `tests/integration/tests/advice.rs::a_lisp_functions_advice_runs_whoever_calls_it`, `::elisp_advice_on_a_command_it_does_not_define_goes_to_the_core` |
| R12 | `core/tests/advice.rs::nothing_on_the_editors_thread_waits_for_advice_or_a_function_in_a_runtime`, `tests/integration/tests/advice.rs::lisp_advice_is_outside_native_advice_on_a_native_command_and_one_undo_step_with_it` |
| R13 | `core/tests/advice.rs::nothing_on_the_editors_thread_waits_for_advice_or_a_function_in_a_runtime`, `tests/integration/tests/advice.rs::lisp_advice_on_a_function_answered_at_once_is_refused_saying_why` |
| R18 | `core/tests/advice.rs::a_package_advises_another_principals_command_or_function_only_with_an_advise_grant`, `::what_only_the_owners_code_runs_is_never_advised_by_guarded_code`, `::native_advice_is_decided_for_the_principal_it_is_added_for`, `::describe_function_names_each_pieces_adder_and_source`, `core/tests/decide_matrix.rs::every_principal_against_every_request_kind`, `packages/api/tests/advice.rs::advice_runs_as_the_package_that_added_it_and_goes_with_it`, `tests/integration/tests/advice.rs::a_package_advises_anothers_command_only_with_a_grant_and_its_advice_runs_as_it`, `::describe_function_says_each_pieces_adder_and_where_it_was_added` |
| R15 | `core/tests/hooks_services.rs::a_service_asked_while_drawing_is_answered_from_lisp_only_by_pushed_data_checked`, `tests/integration/tests/hooks_services.rs::a_service_the_core_asks_while_drawing_is_answered_from_lisp_only_by_pushed_data` |
| R19 | `core/tests/hooks_services.rs::only_a_hooks_owner_and_the_owners_code_run_it`, `core/tests/decide_matrix.rs::every_principal_against_every_request_kind`, `tests/integration/tests/hooks_services.rs::only_a_hooks_owner_and_the_owners_code_run_it` |
| R80 | `core/tests/hooks_services.rs::a_hook_a_package_defines_is_heard_with_its_values_and_has_one_owner`, `packages/api/tests/api.rs::a_packages_hook_reaches_lisp_with_its_values_and_goes_with_its_package`, `tests/integration/tests/hooks_services.rs::a_hook_the_control_lisp_defines_and_runs_is_heard_in_every_language`, `::a_native_packages_hook_is_heard_from_the_control_lisp_and_elisp`, `::elisps_add_hook_of_a_hook_the_core_runs_goes_to_the_core` |
| R81 | `tests/integration/tests/hooks_services.rs::a_hook_the_control_lisp_defines_and_runs_is_heard_in_every_language` |
| R82 | `core/tests/hooks_services.rs::a_lisp_annotation_is_asked_once_without_waiting_and_drawn_when_it_comes`, `tests/integration/tests/hooks_services.rs::a_lisp_annotator_answers_later_and_the_prompt_draws_without_it_first` |
| R83 | `core/tests/hooks_services.rs::a_guarded_package_hears_another_principals_hook_only_with_a_hook_grant`, `::a_guarded_package_answers_a_service_only_with_a_service_grant`, `core/tests/decide_matrix.rs::every_principal_against_every_request_kind`, `tests/integration/tests/hooks_services.rs::a_guarded_package_hears_another_principals_hook_only_with_a_hook_grant`, `::a_guarded_package_answers_a_service_only_with_a_service_grant` |
| R84 | `core/tests/hooks_services.rs::an_owner_only_hook_is_heard_by_no_guarded_code_granted_or_not`, `core/tests/decide_matrix.rs::every_principal_against_every_request_kind`, `tests/integration/tests/hooks_services.rs::an_owner_only_hook_is_heard_by_no_guarded_code_granted_or_not` |
| R14 | `core/tests/functions.rs::a_native_function_answers_at_once_by_name`, `::a_lisp_function_answers_later_and_call_sync_refuses_it`, `::a_call_waiting_on_a_runtime_that_ends_is_answered`, `tests/integration/tests/functions.rs::rust_calls_a_lisp_function_whose_answer_comes_later` |
| R16 | `core/tests/functions.rs::a_lisp_function_runs_as_its_owner_in_the_callers_chain`, `::describe_function_says_whose_a_function_is_where_and_how_it_answers`, `core/tests/decide_matrix.rs::every_principal_against_every_request_kind`, `tests/integration/tests/functions.rs::the_owners_call_of_a_packages_function_runs_as_the_package`, `::a_lisp_functions_edits_are_the_lisps_in_one_undo_step`, `::the_control_lisp_calls_a_native_packages_function_by_its_name`, `::the_owners_control_lisp_calls_an_approved_elisp_librarys_function`, `::elisp_finds_the_registrys_functions_through_symbol_function` |
| R17 | `core/tests/functions.rs::a_package_calls_another_principals_function_only_with_a_function_grant`, `::a_native_packages_function_is_called_by_a_package_only_with_a_grant`, `::an_owner_only_function_is_no_other_principals_whatever_it_is_granted`, `core/tests/decide_matrix.rs::every_principal_against_every_request_kind`, `tests/integration/tests/functions.rs::a_package_without_a_function_grant_calls_no_other_principals_function` |
| R20 | `core/tests/use_package_powers.rs::the_trust_question_asks_for_what_the_manifest_asks_for_and_yes_grants_it`, `::an_elisp_header_or_a_recipe_says_what_it_asks_for_and_cookies_what_loads_it`; native manifests by `packages/api/tests/powers.rs::a_native_package_runs_only_the_programs_its_manifest_declares` |
| R21 | `packages/api/tests/powers.rs::a_native_package_reads_and_writes_only_the_files_its_manifest_declares`, `::a_native_package_reaches_only_the_hosts_and_the_configured_server_its_manifest_declares`, `::a_native_package_runs_only_the_programs_its_manifest_declares`, `core/src/net.rs::a_copy_held_to_a_package_reaches_only_its_sockets_files_and_hosts`, `core/tests/use_package_powers.rs::grants_narrow_what_the_manifest_asks_for_and_never_widen_it`, `::an_elisp_package_without_edom_powers_gets_nothing_beyond_the_default` |
| R85 | `packages/api/tests/powers.rs::a_native_package_calls_and_advises_another_package_only_as_its_manifest_declares`, `::a_native_package_hears_and_answers_only_what_its_manifest_declares`; the owner's `Program` setting by edom-agda's own test of it, in its repository |
| R22 | `core/tests/package_model.rs::a_former_name_enables_and_sets_the_package_with_a_note`; the packages' own names by each package repository's spec |
| R23 | `core/tests/package_model.rs::a_second_provider_of_a_feature_is_refused` |
| R24 | `core/tests/package_model.rs::an_upstream_setting_name_is_an_alias_of_the_packages_own` |
| R26 | `core/tests/package_model.rs::packages_are_registered_after_those_they_need_whatever_the_order`, `::a_package_whose_dependency_is_not_in_the_build_is_listed_and_not_enabled` |
| R28 | `packages/api/tests/machinery.rs::a_jobs_posts_and_then_run_on_the_editors_thread_in_order` |
| R29 | `packages/api/tests/machinery.rs::run_soon_runs_at_the_next_poll_and_not_before` |
| R30 | `packages/api/tests/machinery.rs::nothing_of_a_job_runs_once_its_package_is_disabled` |
| R31 | `packages/api/tests/machinery.rs::a_cancelled_job_still_hands_back_what_its_work_returned` |
| R32 | `core/src/process/bounded.rs::a_bounded_run_keeps_what_it_printed_and_how_it_ended` |
| R33 | `core/src/process/bounded.rs::a_run_past_its_limit_is_killed_and_truncated` |
| R34 | `core/src/process/bounded.rs::a_run_past_its_deadline_or_cancelled_is_killed`, `::a_watchdog_check_stops_the_child_before_its_deadline` |
| R35 | `core/src/process/bounded.rs::a_streamed_run_hands_its_output_in_order_and_keeps_none` |
| R86 | `core/src/process/bounded.rs::a_cancelled_git_ends_and_leaves_no_index_lock`, `::a_run_past_its_deadline_is_asked_to_end_then_killed` |
| R36 | `packages/api/tests/machinery.rs::state_or_default_makes_the_state_once_and_it_goes_with_the_package` |
| R37 | `packages/api/tests/machinery.rs::display_buffer_reuses_splits_or_takes_another_window`; agda's info window by `packages/agda` R20 and R58 |
| R38 | `packages/api/tests/machinery.rs::a_window_resized_by_hand_is_not_fitted_again`; agda's by R59 |
| R39 | `packages/api/tests/machinery.rs::replacing_an_owners_ranges_keeps_the_same_and_touches_no_other` |
| R40, R41 | `packages/api/tests/machinery.rs::diagnostics_are_ranges_by_severity_counted_and_walked_through`; lsp's by its diagnostics tests |
| R45 | `packages/api/tests/machinery.rs::a_process_buffer_keeps_the_end_of_what_its_run_printed`; helia's R70, R71 and latex's R34 tests |
| R46 | `packages/api/tests/machinery.rs::a_process_buffer_keeps_the_end_of_what_its_run_printed`, `core/src/compile.rs::a_character_split_between_reads_is_kept_back` |
| R47 | `packages/api/tests/machinery.rs::a_new_run_of_a_name_stops_the_one_before`; helia's edom-helia's a_killed_builds_last_output_does_not_reach_the_next_build |
| R48 | `packages/api/tests/machinery.rs::output_is_kept_and_shown_once_the_buffer_is_made` |
| R49 | `packages/api/tests/machinery.rs::restoring_a_snapshot_gives_the_text_and_its_saved_state_back`; lsp's rename and wgrep's tests that a failed change is taken back |
| R42, R43, R44 | `packages/api/tests/machinery.rs::next_error_moves_through_the_list_set_last_errors_first`; a file place by latex's R23 tests, a buffer's diagnostics by lsp's `M-g n` |
| R50, R51, R52 | `core/src/section.rs::a_section_buffer_finds_point_again_and_the_things_around_it`, `::section_motions_skip_what_is_not_a_stop_and_stay_among_siblings`, `::folding_on_a_body_line_folds_its_section_and_cycling_opens_or_folds_all`; vc's by its section tests |
| R54, R55 | `core/src/tabulated.rs::rows_are_cut_padded_and_one_line_each`, `::sorting_keeps_groups_together_in_their_first_order`; helia's lists by `packages/helia` R18 and R66, bookmark's by its list tests |
| R58 | `core/src/file_local.rs::the_block_at_the_end_is_read_with_its_prefix_and_suffix`, `::the_first_line_names_a_mode_or_pairs_and_the_block_wins`; latex's `TeX-master` by its R10 tests |
| R59, R60 | bookmark's edit tests (`packages/bookmark/tests/bookmarks_edit.rs`) |
| R61 | `packages/dist/tests/boundary.rs::no_crate_outside_the_packages_names_a_package` (the fixture); each package repository's no_crate_of_the_core_names_the_package and a distribution's run of the same check |
| R62, R63 | `core/src/edit_group.rs::a_group_is_one_undo_step_in_each_buffer`, `::a_failed_group_puts_every_buffer_it_changed_back`; lsp's rename and wgrep's failed writes |
| R65 | `packages/api/tests/facade.rs::only_remote_control_turns_remote_control` |
| R64 | `engine/src/leaf.rs::a_face_with_a_wavy_underline_gets_a_wave_in_its_colour` (engine/rendering R19) |
| R66, R67 | `core/src/jsonrpc.rs::json_rpc_over_a_unix_socket_answers_notifies_and_times_out`, `::a_child_speaks_content_length_and_answers_the_servers_requests`; `Unreachable` by `::a_socket_nobody_listens_on_is_unreachable`; helia's daemon tests |
| R66 | edom-lsp's one_server_cannot_answer_or_diagnose_for_another (ids are the connection's) |
| R68 | `core/src/jsonrpc.rs::a_delayed_request_waits_and_a_newer_one_or_a_cancel_replaces_it`; lsp's completion after a pause |
| R69 | `core/src/jsonrpc.rs::a_child_speaks_content_length_and_answers_the_servers_requests` |
| R70 | `core/src/jsonrpc.rs::a_full_inbox_holds_the_reader_back_and_drops_nothing` |
| R71 | `core/src/jsonrpc.rs::a_child_speaks_content_length_and_answers_the_servers_requests`, `::a_daemon_line_over_the_limit_closes_the_connection`, `::a_header_block_without_a_length_or_cut_off_ends_the_connection` |
| R72 | `packages/api/tests/completion.rs::a_completion_function_is_asked_after_typing_and_its_candidates_narrow`, `::candidates_promised_for_later_are_offered_or_given_up`; lsp's completion after a pause |
| R73 | `packages/api/tests/completion.rs::candidates_promised_for_later_are_offered_or_given_up` |
| R74, R75 | `packages/api/tests/completion.rs::a_completion_function_is_asked_after_typing_and_its_candidates_narrow`, `::candidates_promised_for_later_are_offered_or_given_up`; lsp's R22 and R55 |
| R76 | `packages/api/tests/completion.rs::accepting_replaces_what_was_typed_records_the_pick_and_calls_the_exit`; lsp's R23 |
| R77 | `core/src/shr.rs::blocks_lists_and_pre_are_laid_out_and_markup_is_decoded`; helia's reader by `packages/helia` R19 |
| R78 | `core/src/shr.rs::only_web_and_mail_links_are_targets_by_themselves`, `::a_callers_marks_come_first_and_meet_the_targets_inside`; helia's targets by `packages/helia` R19 and R64 |
| R87 | `tools/catalogue/src/tests.rs::every_request_is_dispatched_or_says_why`, `lisp-host/tests/dispatch.rs::every_request_the_host_serves_goes_through_dispatch`, `::the_host_calls_the_core_only_through_dispatch_or_says_why` |
| R88 | `protocol/src/api_info.rs::api_info_holds_every_operation_on_the_wire_with_its_types`, `tools/catalogue/src/tests.rs::an_operations_grants_are_its_own_or_its_decides`, `tests/integration/tests/runtimes.rs::a_program_runtime_asks_api_info_defines_a_command_and_edits_through_a_transaction` |
| R25, R89 | `tests/integration/tests/runtimes.rs::a_program_runtime_asks_api_info_defines_a_command_and_edits_through_a_transaction`, `::a_program_runtime_is_refused_what_its_manifest_does_not_grant`, `::the_program_is_confined_by_seatbelt_and_inherits_nothing` |
| R79 | `protocol/src/message/golden.rs::every_query_and_operation_keeps_its_wire_form`, `lisp/runtime/tests/operations-golden-test.rkt::"every query and operation is written as the core writes it"`, `tools/catalogue/src/tests.rs::every_operation_is_in_every_binding_it_does_not_leave_out` (each operation on the wire has a golden form) |

## 10. Divergences

- **D8.** Step 10 (decision 0189) routes the Lisp host's requests through generated
  request types served by `edom_api::host::dispatch`, typed as the wire decoder gives them,
  not the design's `dispatch(ed, name, args)` over values; a runtime that sends values by
  name (Wasm, step 15) adds that entry. Most bindings call the core's method for Lisp
  (`define_lisp_command`, `lisp_add_hook`, ...), not a method of `Ed`: a native package
  defines with handlers and hears typed events, so the two share the operation, not the
  method; two share `Ed`'s (`process-send`, the echo of `message`). Queries are answered
  through `Editor::query_mut`, which asks the owner about a refused grant, where `Ed::query`
  does not. `file` and `net` reach no method of the core: the host's workers make them
  under the broker's grants, off the editor's thread. `hello`, `ready`, `chain` and
  `gc-pause` are the protocol's own. `process-start` is decided by the host
  (`Editor::decide` with `StartProgram`) before its binding starts the program, as before.
  The host's other calls of the core (44 methods: the principal and chain a request is
  made in, the reads that decide whom it serves, run-command's answer, invokes, prompts and
  loads of the core's side) are listed with their reasons in `lisp-host/tests/dispatch.rs`.
  The control Lisp stubs and the Elisp primitives are not generated yet (D3).
- **D7.** Step 9 (decision 0187) holds a native package to its powers where the core knows
  its code runs (`Editor::native_package_now`): a copy of `Ed::files` or `Ed::net` made
  outside it (a hook with no package recorded) is held to nothing, and in-process code is
  not confined (design §5): a hostile package is not held, a well-behaved one is. Its
  programs are held by name, not by arguments; running commands, edits and queries are
  decided for the request's principal as before, not as the package. A Lisp package's
  `(file "D" read)` is a file grant, which reads and writes. A recipe's powers are its
  list after the source and pin, not `#:powers` (keywords are not data on the wire).
  `#:grants ()` cannot be told from no `#:grants`: both give the manifest's powers.
  elisp-lite's analysis of what a library calls is not shown in the trust question yet.
- **D1.** R5, R8, R18's redefinition and R25 are not built; each diverges
  from the code until its migration step lands (design §7).
- **D6.** Step 8 (decision 0186) answers from Lisp only `annotate` later and seven services
  by pushed data (`mode-name`, `buffer-icon`, `keep-in-session`, `default-directory`,
  `url-keywords`, `url-candidates`, `hold-quit`); `save`, `revert`, `open-directory`,
  `preview-place`, a mode-line segment and `focus-layer` are not answered from Lisp yet, and
  pushed data is set with `service-set`, not `setq-local mode-name`. A Lisp-defined hook is
  heard by Lisp and Elisp, not by native code (no `Ed` method subscribes by name), and
  `run-hooks` runs only Lisp's functions; an Elisp `defvar` hook is not a hook of the
  registry. Elisp's `LOCAL` hooks and `after-change-functions` stay Elisp's. R83 is
  stricter than design §2.6 ("anyone may add to a hook", "any package may provide one"): a
  guarded package needs a grant for another's hook and for any service.
- **D5.** Step 7 (decision 0185) keeps every piece of advice in the core, but composes each
  where its code runs, so not every mix runs: native advice on what a Lisp runtime defines
  is refused (`not-sync`: its `next` would wait); on a native command the Lisp advice is
  always outside the native advice, whatever the depths; Lisp advice runs where a key, a
  prompt or Lisp runs a command, not when a native command runs another inside the core;
  advice on a name another runtime runs (a native command runs in the owner's) is refused
  (`effect-denied`), so a guarded package in the sandbox advises only what the sandbox
  runs; a runtime's direct call of its own function runs only its package's and the
  owner's advice from that runtime. Elisp's own functions keep their advice in Elisp (D4).
  Since step 9 (decision 0187) native advice is decided as its package (R85).
- **D4.** Step 6 (decision 0184) built function cells, not yet every cell: a command is not
  a function cell (`call` of a command's name answers `unknown-function`; `run-command` runs
  it and returns its value, R9), Elisp `defun`s are not cells (the owner's control Lisp in
  the same runtime reaches an approved library's, nothing else does), and R8's naming rule
  is not enforced. Every package can keep it since decision 0197 (a feature lists its
  upstream functions); the native packages' features do not list their commands and
  keymaps yet (decision 0182's open item, step 11's audits), so a check would refuse
  them. R16 and R17 are stricter than design §2.6: another principal needs a
  `function` grant for any function not its own, the core's and native packages' included.
- **D3.** Step 5 (decision 0183) put in the catalogue every method of `Ed` and every query
  and operation of a batch; step 10 (decision 0189) the other requests and notifications
  of the protocol (`run-command`, `process-start`, ...), whose messages are still encoded
  by hand in `protocol/` and `lisp/runtime/wire.rkt`. The bindings generated are the
  protocol's `Query` and `Op`, the Racket encoders, the forwarding methods of `Ed`, the
  lists in `docs/reference/protocol.md` and the request types of `dispatch`; the control
  Lisp stubs, the Elisp primitives and `docs/reference/api.md` are not generated yet (R2,
  R4 over the bindings that exist). Fourteen more Rust-only operations whose names a
  request took are named `ed-NAME` (`ed-define-command`, `ed-message`, ...). An operation only Rust binds has its Rust signature as its arguments and
  return type until it gets a second binding, and its `decide` is `none`, as `decide` sees
  no in-process call. Eight Rust-only operations whose Rust name is a wire operation's
  (`Ed::point` and the query `point`, ...) are named `ed-NAME` until the renames merge
  each with its twin.
- **D2.** R23 and R24 hold for native packages and for Lisp and Elisp packages of a feature's
  name, which are refused while a native package holds it; Elisp's `(require 'FEATURE)` of
  a held feature is not refused yet, nor is an upstream name the native package does not
  map unbound, and an upstream setting name is an alias while its package is registered,
  not only while it holds the feature.
