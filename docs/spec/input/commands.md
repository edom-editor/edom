# Commands

## 1. Scope

This part defines commands: what a command is (name, effect class, docstring, source,
handler), how one is defined natively and from the control Lisp, what each effect class
permits, how a command is invoked (from a key, `M-x`, a prompt, another command, `run-command`
from Lisp), its arguments (the prefix argument, a caller's arguments, `#:interactive`
specs), the command loop around a native command (undo grouping, the state carried to the
next command, `post-command-hook`), the invoke budget and commands running in the
background, cancellation (`C-g`, the protocol's `cancel`, `CancelToken`), nested commands,
and `describe-function`'s view of a command.

It does not cover how keys reach a command name (spec/keymaps.md), what any particular
command does, the minibuffer and prompts (spec/minibuffer.md), hooks and advice in general
(spec/settings-hooks-modes.md), or the wire encoding of `invoke`, `done` and `run-command`
(`docs/reference/protocol.md`, which this part follows and refers to by section).

## 2. Terms

- **Command**: a name bound to a `CommandSpec` (name, effect class, docstring, source
  location: a file and a 1-based line) and a handler.
- **Native command**: one whose handler runs synchronously in the core on the editor thread.
- **Lisp command**: one whose handler is the Lisp runtime's (`Handler::Remote`); the core
  hands back a `RemoteInvocation` and the host sends an `invoke`.
- **Effect class**: one of `pure`, `local`, `reversible`, `external`, ordered weakest first.
  `A permits B` when B is no stronger than A (`Effect::permits`).
- **Outermost command**: a command started by a key, `M-x`, a prompt's answer or a host
  (`run_command`), as opposed to one a command runs inside itself (depth > 0).
- **Invoke**: one run of a Lisp command, with an id; it ends with exactly one `done`.
- **Root invoke**: the invoke a key or `M-x` started; invokes serving its `run-command`s
  nest below it.
- **Budget**: how long the host waits for an invoke's `done` before it treats the invoke as
  running in the background (editor's monotonic clock).
- **Prefix argument**: an optional signed 64-bit integer typed before a command (`C-u`,
  digits, `-`); edom has no separate raw form.

## 3. Interface

### Commands

| Command | Effect | Default keys | Contract |
|---|---|---|---|
| `universal-argument` | local | `C-u` (global) | R20 |
| `digit-argument` | local | `M-0` to `M-9` (global), `0` to `9` (`universal-argument`) | R21 |
| `negative-argument` | local | `M--` (global), `-` (`universal-argument`) | R22 |
| `execute-extended-command` | local | `M-x` (global), `SPC :` (leader) | Reads a command name and runs it with this command's prefix argument (R30). `cut-selection-or-execute-extended-command` (no key by default; an init file binds it, often on `s-x`) runs it when nothing is selected. |
| `keyboard-quit` | local | `C-g` (global) | R50 |
| `describe-function` | local | `C-h f` (global), `SPC h f` (leader) | R60 to R62 |
| `progress-cancel` | local | none | Cancels one running job chosen by its message (R53). |

### Rust (`edom_core`, the commands part of `edom_api`)

- `Command::new(name, effect, doc, source)`, `.keys(&[(layer, key)])`, `.evaluates()`,
  `.run(f)`; `Editor::define_command(Command)`; `define_command_with(spec, handler)`;
  `define_lisp_command(spec, package)`; `remove_command(name)`; `command(name) ->
  Option<&CommandSpec>`; `command_kind(name) -> Option<HandlerKind>`; `commands()` (sorted
  by name); `command_package(name)`; `command_evaluates(name)`; `mark_evaluates(name)`;
  `wrap_native(name, wrap)`.
- `Invocation { command, buffer, prefix_arg: Option<i64>, last_key: Option<KeyChord>, args:
  Vec<Value> }`: what a native handler is called with.
- `RemoteInvocation { command, args, buffer, point, point_max, rev, focus, prefix_arg,
  advice }`: what the host sends as `invoke` (`docs/reference/protocol.md` section 6).
- `Editor::run_command(name, prefix_arg)`, `run_command_with_args(name, prefix_arg, args)`
  return `KeyOutcome` (spec/keymaps.md).
- `Editor::run_command_for_invoke(invoke, (caller, caller_effect), buffer, name, prefix_arg,
  args)`, `run_command_for_invoke_as(..., original)`, `run_command_for_invoke_by(...,
  principal, ...)`: the core's side of the protocol's `run-command`; `Ok(None)` a native
  command ran, `Ok(Some(invocation))` a Lisp command to dispatch, `Err` refused or failed.
- `Editor::request_cancel()`, `take_cancel()`; `prefix_arg()`; `effect_violations() ->
  &[String]` (R73).
- `CancelToken::new()`, `is_cancelled()`, `cancel() -> bool`, `on_cancel(f) -> OnCancel`;
  `ProgressReporter` (`core/src/progress.rs`); `Editor::make_progress_reporter`,
  `progress_reporters()`, `cancel_progress(id)`.
- `lisp-host`: `LispHost::invoke(editor, invocation, budget) -> InvokeOutcome` (`Done`,
  `Failed(error)`, `Background(id)`, `Prompting(id)`), `pump`, `resume`,
  `cancel_background`; `Session::key`, `Session::run_command`, `Session::pump`;
  `HostConfig::invoke_budget` (default 4 ms); `MAX_COMMAND_DEPTH` (8).

### Lisp (`lisp/control/main.rkt`)

- `(define-command NAME [#:effect CLASS] ["DOC"] BODY ...+)` and
  `(define-command (NAME ARG ...) [#:effect CLASS] [#:interactive SPEC] ["DOC"] BODY ...+)`.
- `(run-command COMMAND ARG ... [#:prefix-arg N] [#:buffer ID])`.
- `(prefix-arg)`, `(prefix-numeric-value)`, `(invoke-args)`, `command?`, `command-name`.
- `make-progress-reporter`, `progress-reporter-update`, `progress-reporter-done`.

### Hooks

- `post-command-hook`: no arguments; after every outermost command (R40, R41).

## 4. Behaviour

Rules are numbered in groups of ten by topic; a number skipped between groups was never
used.

### Definition

- **R1.** A command's name MUST be unique among commands; defining a name again MUST
  replace the earlier command's spec and handler, and the keys bound to the name MUST then
  run the new handler (spec/keymaps.md, keys resolve at lookup time).
- **R2.** `define_command` MUST bind every `(layer, key)` its `.keys` names after defining the
  command; a native command without `.run` is a programming error (the definition panics).
- **R3.** `remove_command` MUST remove the command and leave its key bindings; a key bound to
  a command that is not defined then fails with `unknown-command` (R31).
- **R4.** A Lisp command MUST be registered with `define-command` on the wire carrying name,
  effect, docstring, source (file, line) and optionally the package being loaded. The core
  MUST refuse to let Lisp redefine a native command ("NAME is a native command and cannot
  be redefined"), except a use-package stub its own package replaces.
- **R5.** The control Lisp's `define-command` MUST default the effect class to `reversible`,
  MUST reject a class other than the four at expansion time ("effect class must be one of
  pure, local, reversible, external"), MUST take a string literal before at least one more
  body form as the docstring (else the docstring is empty), and MUST record the file and
  line of the form. `#:interactive` on a command without arguments MUST be a syntax error.
- **R6.** A command marked `evaluates` (or named by `mark_evaluates`) evaluates code given to
  it with the owner's rights; remote control MUST NOT run such a command (SEC-0088).

### Effect classes

- **R10.** The order MUST be `pure < local < reversible < external`, and `A permits B` iff
  `B` is no stronger than `A`.
- **R11.** `run-command` from a Lisp command declared `C` MUST refuse a command whose class
  is not permitted by `C`, with `effect-denied` and the message `CALLER is declared C and
  may not run NAME, which is E`; nothing runs. `exit-minibuffer` MUST count as `external`
  for this rule.
- **R12.** A native command run inside a command that a Lisp command asked for MUST be
  refused with `effect-denied` when it is `external` and the Lisp caller's class does not
  permit `external`.
- **R13.** A Lisp batch (`ops`) inside an invoke MUST be refused as a whole with
  `effect-denied` when one of its operations needs more than the invoke's command declared:
  `set-point` and `set-position` need `local`, other text and tree operations
  `reversible`, a `set-attr` of `value` or `edom-do` and a `remove-node` on a live web page
  `external`. A batch outside any invoke is held to nothing.
- **R14.** The run of a hook's functions MUST be held to `external`.
- **R15.** A native command's own class is not checked before its handler runs; what the
  handler did is checked after it returns (R73).
- **R16.** While the minibuffer holds a question only the owner answers, a `run-command`
  in the minibuffer's buffer MUST be refused with `effect-denied` (SEC-0069).
- **R73.** When a native command declared `pure` or `local` returns, every text edit it
  logged itself (a transaction of kind `Edit` with a change to a text leaf, outside any
  Lisp invoke's batch, made since it started and not by a command it ran) MUST be recorded
  in `effect_violations()` as `NAME is declared CLASS and edited buffer B` (B the buffer of
  its last such edit). The edits MUST stay applied: the check finds a wrong declaration and
  refuses nothing. Undo and redo entries, tree and attribute changes, and text the editor
  writes for display without a transaction (*Help*) are not edits for this rule.
- **R74.** A command's class MUST be recorded with it and reported (`describe-key`,
  `describe-function`). Keyboard macros and agents are not yet held to asking before an
  `external` command (the project brief: "enforced later; declare it now"); nothing in this
  version refuses or asks on account of the class beyond R11 to R13, R16 and R73.

### Invocation and arguments

- **R20.** `universal-argument` with no prefix argument MUST start one of value 4 and turn
  the `universal-argument` layer on; each further `C-u` while no digit and no `-` has been
  typed MUST multiply it by 4 (`C-u C-u` is 16, three are 64); a `C-u` after digits or `-`
  MUST end the argument's typing (the layer goes off, the value stays), so a following digit
  is the command.
- **R21.** `digit-argument` MUST take the digit of the key that ran it (`bad-key`, "digit-argument
  needs a digit key", if none), and set the digits to `digits * 10 + d` (saturating),
  turning the layer on.
- **R22.** `negative-argument` MUST flip the sign. The value MUST be: the digits if any,
  else 1 if negated, else 4 to the power of the number of `C-u`s; negated if the sign is
  negative (`C-u -` and `M--` are -1, `C-u - 2` is -2).
- **R23.** The three prefix-argument commands MUST keep the argument for the next command
  and set the message `Prefix argument: N`. Any other command (including an unbound key and
  `keyboard-quit`) MUST consume it: the next command receives it, and it is gone after.
- **R24.** A native command MUST receive `Invocation` with the current buffer, the prefix
  argument, the last chord of the key sequence (`None` when not run from a key), and the
  caller's arguments (empty from a key; the accepted string for a command a prompt runs).
- **R25.** A Lisp command MUST be invoked with `args`, `buffer`, `point`, `point-max`,
  `rev`, `focus` (all of the current buffer when the command starts), `prefix-arg`,
  `deadline-ms` (the budget rounded up to whole milliseconds), and `advice` when advised.
- **R26.** A control-Lisp command with arguments MUST be called with the caller's
  arguments when given; with none and a reader (`#:interactive`), with what the reader
  returns; the number MUST equal its arity, or it fails ("takes N arguments", with ", and has
  no #:interactive to read them" when it has no reader).
- **R27.** An `#:interactive` string MUST be read one code a line, after stripping a leading
  run of `*`, `@`, `^` (which change nothing), skipping empty lines: `s` `read-string`; `n`
  `read-number`; `N` the prefix argument's numeric value if there is one, else
  `read-number`; `b` a completing read of the buffer names requiring a match, `B` the same
  not requiring one; `f` `read-file-name` requiring an existing file; `F` `read-file-name`;
  `D` `read-directory-name` requiring an existing directory; `c` `read-char`; `r` two
  arguments, `(region-beginning)` and `(region-end)`; `d` `(point)`; `i` `#f`; `p`
  `(prefix-numeric-value)` (1 without one); `P` `(prefix-arg)` (an integer or `#f`). The text
  after the code is the prompt. Any other code MUST fail naming the supported ones.
- **R28.** An `#:interactive` expression MUST be evaluated when the command runs with no
  arguments, and its value is the argument list.
- **R29.** A control-Lisp command's body error that carries no kind MUST reach the core as
  `done` with kind `control-error`.

### The command loop

- **R30.** `execute-extended-command` MUST read a command name and run that command with
  the prefix argument `M-x` received.
- **R31.** Running a name that is no command MUST fail with `unknown-command`, message
  `no command NAME` (shown as `unknown-command: no command NAME`), and run nothing.
- **R32.** Before an outermost command runs, the message MUST be cleared and the state kept
  for the next command reset; a command run by another command MUST NOT clear the message.
- **R33.** When the buffer's file changed on disk since it was read, the first outermost
  command that would edit it MUST ask first and run only once the answer is `y`
  (FILES-0016; the file part's specification).
- **R34.** An advised command run as an outermost command, or any Lisp command, MUST be
  handed to the Lisp host as a `RemoteInvocation`; a native command run inside another
  command MUST run without its advice.
- **R35.** All edits a native outermost command makes, in any buffer, MUST form one undo
  step, except that consecutive `self-insert-command`s MUST share a step up to 20 typed
  characters while amalgamation is on. All edits of a root invoke and of everything nested
  below it (native commands it runs, Lisp commands it runs, their batches) MUST form one undo
  step.
- **R36.** After an outermost native command the core MUST, in order: end transient menus'
  part, close the undo group, end the command (consume the prefix argument unless kept;
  drop the goal column unless kept; note whether it killed and yanked for the next
  command), run evil's and the windows' after-command work, refresh the minibuffer, note
  the command for remote control, run the packages' after-command work (R40), ask the next
  pending trust question if no prompt was accepted, and, if the command accepted a prompt,
  run what the prompt was opened for as a command of its own, whose outcome is the key's.
- **R37.** A native command MAY ask, with `then_run_lisp`, that a Lisp command run after it;
  if the native command succeeded as an outermost command, the key's outcome MUST be that
  Lisp command's invocation, or, when that command is not a Lisp command, `Failed` with
  `no-lisp` ("CMD needs the Lisp runtime (NAME is not defined)").
- **R38.** A native command that fails MUST set the message to `KIND: MESSAGE` and return
  `Failed`; its edits made before the error stay applied.

### post-command-hook

- **R40.** After every outermost native command, native handlers of `post-command-hook`
  MUST run; Lisp handlers MUST NOT run for a command a Lisp command or a hook's function ran.
- **R41.** When a Lisp command a key or `M-x` ran has ended (done or failed within its
  budget), the host MUST queue Lisp's `post-command-hook`. There is no `pre-command-hook`.

### Budgets and the background

- **R45.** The host MUST wait for a root invoke's `done` at most its budget (default 4 ms,
  `HostConfig::invoke_budget`), serving the invoke's requests meanwhile, checking the
  deadline before every message so that at most one request is served past it.
- **R46.** If the deadline passes first, the invoke MUST be marked as running in the
  background, the message `CMD is still running in the background` set, and control
  returned to the input loop; its later requests MUST be served between frames (`pump`).
  When it ends: on success, if the message is still that notice, it becomes `CMD finished`;
  on failure, `CMD failed in the background: KIND: MESSAGE`; on `quit`, `Quit`.
- **R47.** A background command's batch whose base revision is not the buffer's revision
  (the user edited or moved point since) MUST be refused with `stale`, and the command
  fails with it; what it applied before stays and can be undone.
- **R48.** While an invoke waits for the answer to its `read-from-minibuffer`, its budget
  MUST stand still: the host returns at once with `Prompting`, keeps what is left, and after
  the answer waits again for at most that much, within the key that answered.
- **R49.** A nested Lisp command (one serving a `run-command`) MUST NOT be waited for by the
  host; the root invoke's budget keeps running and it goes to the background when that is
  used up, whatever is nested below it. A hook run's invokes carry an advisory
  `deadline-ms` of 50.

### Cancellation

- **R50.** `keyboard-quit` MUST: deactivate the mark of the current buffer, end a pending
  character read, end a query-replace, end `describe-key` reading, request cancellation,
  then cancel the progress jobs of the command run before it (saying `Quit: the job was
  cancelled` if it cancelled any), else stop a page that is loading (saying `Stopped
  loading`), else say `Quit`. The pending keys and the prefix argument go with it (R23).
- **R51.** After a key, if cancellation was requested, the session MUST ask the host to
  cancel every invoke running in the background and every hook run not ended, by sending
  `cancel` for each.
- **R52.** On `cancel`, the runtime MUST stop the invoke at its next safe point, drop the
  edits it queued and has not sent, and answer `done` with error `cancelled`; an invoke
  waiting behind another MUST never start and get the same answer; an invoke already done
  or unknown MUST be ignored. If the cancelled invoke waits on a nested Lisp command, the
  innermost running command MUST be stopped first and each answers `done`, innermost first.
  Batches already sent stay applied.
- **R53.** A `CancelToken` MUST be settable once: `cancel()` returns `true` only the first
  time, and runs each callback hung with `on_cancel` exactly once; `on_cancel` on a token
  already cancelled MUST run the callback at once; dropping the returned `OnCancel` before
  cancellation MUST take the callback off. `C-g` MUST cancel the jobs of the command the
  owner ran last (if he has run nothing else since); a job started outside any command MUST
  be stopped only by `progress-cancel`.
- **R54.** A Lisp command's progress reporter MUST be done when its invocation ends.
- **R75.** A native command run by `run-command` MUST run to its end on the editor thread:
  `cancel` and `C-g` do not interrupt it (`docs/reference/protocol.md` section 6).
  `keyboard-quit`'s request to stop reaches the Lisp commands running in the background
  (R51) and the progress jobs of the command run before it (R50, R53) only, as its
  docstring says.

### run-command and nesting

- **R60.** `run-command` MUST name a live invoke (or, for a hook's run, the hook's invoke);
  a request for one that has answered `done`, or an id the core never sent, MUST be refused
  with `not-running`.
- **R61.** The command MUST run in `buffer` (default: the invoke's). If that is not the
  current buffer it MUST be made current for the command and the previous buffer made
  current again afterwards, unless the command left the buffer itself; while a prompt is open
  a request for another buffer MUST be refused with `not-current` and nothing runs.
- **R62.** A native command MUST run on the editor thread before the next message is read
  and the reply follow at once, `(ok (REV PROMPT))` with the buffer's revision after the
  command (or `()` if the command removed it) and whether a prompt is open. `run-command`
  of a native command from inside a native command MUST be refused (`bad-message`,
  "run-command inside a native command").
- **R63.** A Lisp command MUST be sent as an `invoke` that names the request, not waited
  for; the reply MUST come when that invoke answers `done`. A chain of Lisp commands MUST
  be at most 8 deep: a `run-command` of a Lisp command at depth 8 MUST be refused with
  `too-deep` ("NAME would be Lisp command number 9 in a chain of run-command; the limit is
  8").
- **R64.** If an invoke ends while a Lisp command it asked for has not answered, the core
  MUST forget that command's invoke (a later `done` for it is ignored) and answer the
  request with `cancelled`; the runtime MUST answer, not run, an invoke for a request
  nobody waits on.
- **R65.** With `original`, the command MUST run as defined, without its advice.
- **R66.** Before sending `run-command` the runtime MUST send its queued edits and wait for
  their reply, so the command sees them and does not run if they were refused.
- **R67.** A command that reads its argument in the minibuffer when given none MUST open its
  prompt and return; the reply says a prompt is open, and what the prompt was for runs when
  it is accepted, as a command of its own with its own undo step.

### describe-function

- **R70.** `describe-function` given a name argument MUST NOT read one. For a command name
  it MUST show *Help* whose first line is `NAME is a KIND command (effect: E), WHERE, KEYS.`
  followed by ` DOC` when there is a docstring; KIND is `Lisp` or `native`; WHERE is as
  `describe-key` says it (spec/keymaps.md); KEYS is `bound to K (KEYMAP), ...` or `not
  bound to a key`. The page then lists `Effect:`, `Source:`, `Package:` (if any), `Keys:`
  (every `KEY (KEYMAP)` of `where_is`), `Remapped to: TO here (in KEYMAP)` when a layer of
  the current buffer remaps it, and `Advice:` with one line per advice, outermost first.
- **R71.** A name that is no command, with the control Lisp running, MUST be handed to the
  Lisp (`control-describe-symbol`), which knows its functions; without the Lisp, it MUST
  fail with `bad-input` ("NAME is not a command, and the Lisp that knows its functions is
  not running").
- **R72.** Run with no name and no Lisp, `describe-function` MUST read a command name in
  the minibuffer ("Describe function: "); with the Lisp, the Lisp reads the name from the
  commands (each with `command, CLASS`) and its functions.

### Bounds and units

- **R76.** The prefix argument MUST lie in `[-(2^63 - 1), 2^63 - 1]`: `C-u` repeated
  saturates at `2^63 - 1` (32 or more `C-u`s), digits saturate there (R21), and negation
  of a saturated value gives `-(2^63 - 1)`; `i64::MIN` MUST never be produced. A prefix
  argument from Lisp (`#:prefix-arg`, `invoke`'s and `run-command`'s `prefix-arg`) outside
  that range or not an integer MUST be refused with `bad-message` and nothing runs.
- **R77.** A command MUST convert the prefix argument to a narrower type (a count, an `i32`
  step, a `usize` position) by saturating or by refusing, never by truncating or wrapping:
  `C-u 4294967297 C-x C-+` MUST NOT scale by 1, and no prefix argument MUST make a command
  overflow an integer, panic or abort.
- **R78.** A command that makes text from a count MUST make at most 64 MiB (bytes, UTF-8)
  in one run, whatever the count. `self-insert-command`, `newline`, `just-one-space`,
  `open-line` and `insert-char` MUST refuse a larger count with `bad-input` `N characters
  are too many to insert` before anything is made (spec/core/text.md#R66: a count the user
  typed gets its whole text or a message, never a silently shorter one, as in Emacs, which
  inserts every one). Evil's `p`, `P`, block and visual paste and `.` MUST cut the count to
  at most 10000 copies and 64 MiB, the buffer getting exactly the cut text in one undo step
  (spec/evil.md#R92); `r` is bounded by the line.
- **R79.** A command that repeats a step a count's number of times (motions, `undo` with a
  count, window moves, search repeats) MUST stop at the first step that changes nothing or
  fails, so its time on the editor thread is bounded by the buffer's or the structure's
  size, not by the count.

### The command loop's states

- **R80.** The command loop of one session MUST be in exactly one of: *idle* (no command
  runs); *native* (a native command's handler runs, depth ≥ 1); *waiting* (a root invoke
  is within its budget, the host serving it); *prompting* (a Lisp command waits for its
  prompt's answer, R48). Transitions: idle → native or waiting on a key, `M-x`, a prompt's
  accept or a host's `run_command`; waiting → idle on `done` or `Failed`, → idle with the
  invoke in the background at the budget (R46), → prompting on `read-from-minibuffer`;
  prompting → waiting on the answer, → idle on `C-g` (`quit`) or the prompt's abandon;
  native → idle on return. Any other transition is a bug; in particular a key MUST NOT be
  dispatched while the loop is *native* or *waiting* (spec/keymaps.md R86).
- **R81.** An invoke MUST end exactly once. A second `done` for an invoke that has ended,
  a `done` for an id the core never sent, and a `done` for an invoke the core forgot (R64)
  MUST be ignored and change no buffer, message, undo step or prefix argument.
- **R82.** When the Lisp runtime's connection closes or the runtime is restarted, every
  live invoke (foreground, background, nested, prompting) MUST end as `Failed` with
  `lisp-dead`, its prompt (if one it opened is open) MUST be closed, the undo group of the
  root invoke MUST be closed with what was applied, and keys MUST be dispatched again at
  once (the session MUST NOT wait for the dead runtime).
- **R83.** At most 64 invokes MAY be live at once (foreground, background and queued in the
  runtime). A Lisp command started past that MUST fail at once with `busy` ("64 Lisp
  commands are still running; C-g stops them") and send nothing.
- **R84.** The commands that only type a prefix argument (`universal-argument`,
  `digit-argument`, `negative-argument`) MUST NOT change the state kept for the next
  command other than the prefix argument: a kill, then `C-u 2`, then a kill MUST join the
  two kills (Emacs's `prefix-command-preserve-state`, 549fa2c5), and a yank's
  `yank-pop` state MUST survive them.
- **R85.** A command that fails (R38) or is refused (R11 to R13, R16, R31, R63) MUST still
  end as R36 says: the prefix argument consumed, the undo group closed with whatever was
  applied, and the next key dispatched in a clean state (no pending keys, no pending
  operator, no character read).

### Principals

- **R86.** Every command run MUST be checked against the principal it runs for before its
  handler runs (`principal_may_run`, spec/security/principals.md), at every depth:
  through a key bound by a package, through `run-command` at any depth, through a prompt's
  accept, through a hook's or timer's function, through advice and through
  `then_run_lisp` (R37). The principal of a nested command MUST be that of its outermost
  non-owner caller: a guarded package's command that runs an owner's Lisp command MUST NOT
  make the commands that one runs the owner's.
- **R87.** A Lisp command's declared class MUST bound everything below it (R11, R12): a
  `pure` or `local` command that reaches an `external` one through any chain of
  `run-command`, `then_run_lisp`, advice or a prompt's accept MUST be refused at that step.
- **R88.** A command run for remote control or a guarded package MUST NOT be one marked
  `evaluates` (R6), whatever its grants; and `kill-emacs`, `save-buffers-kill-emacs`,
  `reload-init`, `restart-lisp`, and every command that changes a grant, a trust or a
  remote-control setting MUST be refused for it with `effect-denied` even when the
  principal holds `external` (spec/security/principals.md, SEC-0088, SEC-0091, SEC-0104).
- **R89.** A command's budget MUST be the host's, never the caller's: no Lisp argument,
  `deadline-ms` or advice MAY lengthen how long the session waits for a root invoke beyond
  `HostConfig::invoke_budget` (R45), and a guarded package's hook run MUST be held to its
  50 ms advisory deadline as the owner's is (R49).

### Definition from Lisp, second pass (2026-11-21)

- **R92.** A command name defined from Lisp (`define-command`, a mode's command, an Elisp
  `interactive` defun) MUST be 1 to 200 characters (Unicode scalar values) and contain no
  white space, no control character (U+0000 to U+001F, U+007F to U+009F) and no character
  that hides or reorders text (bidirectional overrides and isolates, zero-width
  characters: `crate::unicode::hides_text`); another name MUST be refused with
  `bad-input` ("a command's name is 1 to 200 visible characters, without spaces") and
  nothing defined. A name is what `M-x`, which-key, `describe-key` and the echo area show
  as the command's identity, so a guarded package cannot list `sаve-buffer` (a Cyrillic
  `а`) or `save-buffer` followed by a zero-width space beside the real one unnoticed:
  every name R92 accepts draws as itself.
- **R93.** A docstring from Lisp MUST be at most 64 KiB (bytes, UTF-8); a longer one MUST
  be cut to that at a character boundary when stored. Where one line of it is shown
  (which-key's entry, `describe-key`'s first line, `M-x`'s and marginalia's annotations,
  `describe-function`'s first line) that line MUST be cleaned as
  spec/input/keymaps.md#R80 cleans labels: control and bidirectional characters removed,
  at most 200 characters.
- **R94.** A guarded package MUST NOT define a command or a mode whose name is a command
  or mode another principal defined: the owner's (an init file's, edom's own Lisp's) or
  another package's. Such a `define-command`, `define-minor-mode` or
  `define-derived-mode` MUST be refused with `not-allowed` ("P may not redefine NAME,
  which Q defined") and change nothing; it MAY redefine its own. A command carries its
  principal (spec/security/principals.md#R6, R8) and a mode its layer
  (spec/input/keymaps.md#R90, R95), so taking over a name would make the owner's keys
  run the package's code and hand it the owner's layer. This is R4's rule for native
  commands extended to every principal, and spec/lisp/elisp-lite.md#R81's for function
  cells made stricter between guarded packages, whose commands and modes, unlike
  functions, carry keys.
- **R95.** The Lisp MUST define at most 65536 commands (all its packages together); a
  `define-command` of a new name past that MUST be refused with `bad-input` ("65536
  commands are defined from Lisp already"), redefining one it may (R94) still allowed, so
  a package's loop cannot grow the command table, and what `M-x` ranks, without bound.
- **R96.** R76's refusal MUST be made where the prefix argument arrives: `run-command`'s
  and `invoke`'s `prefix-arg` of `i64::MIN` (which the wire's integers carry) MUST be
  refused with `bad-message` before the command is looked up, so no command receives a
  value whose negation overflows.

### Hardening, third pass (2026-11-22)

- **R97.** `undo`, `redo`, `evil-undo`, `evil-redo` and every other command that replays the
  undo log (the undo visualizer's moves, spec/core/transactions.md) run for a principal
  other than the owner MUST be refused with `effect-denied` (`P may not edit NAME: only the
  owner edits it`) when a step they would replay changes a buffer that takes only the
  owner's edits (spec/security/principals.md#R44), as an edit of it is: undo and redo are
  edits (they are in `EDITS_ONLY`), and that buffer's steps are the owner's (a rebase list
  he rewrote, an export he is editing), which another principal could otherwise walk back
  to an earlier state or forward to one he undid. The transaction an undo or redo logs
  MUST carry the source and principal of whoever ran it, not `native`.
- **R98.** A name R92 accepts can still look like another: `sаve-buffer` with a Cyrillic
  `а` (U+0430) draws as itself and as `save-buffer`; R92 rules out hidden and reordered
  characters, not look-alikes. So wherever a command a guarded package defined is offered
  or described (`M-x`'s candidates and their annotations, which-key's entries,
  `describe-key`, `describe-function`, `where-is`), its package MUST be shown beside its
  name (`[PACKAGE]`, as spec/input/minibuffer.md#R83 labels prompts), so a look-alike
  never passes as edom's or the owner's command.

### Hardening, ninth pass (2026-11-24)

- **R99.** R94 MUST also hold for a name whose command has gone. When a command of the
  owner's, edom's or a native package's is removed (a native package disabled, a mode
  taken back, `control-eval-register` when the owner's runtime ends,
  spec/input/evil.md#R155), a guarded package MUST NOT define a command of that name while
  a key binding the owner or edom made, or the core itself, still names it; such a
  `define-command` MUST be refused as R94's is (`not-allowed`, "P may not redefine NAME,
  which Q defined"). Otherwise the owner's keys and the core's calls to that name run the
  package's code.

### Hardening, tenth pass (2026-11-24)

- **R100.** *What a command run for another principal leaves running stays that
  principal's.* When a Lisp command runs for a principal *P* other than its own package's
  (R86: an owner's command a guarded package or remote control ran), every continuation
  its code leaves to run after its invoke has ended MUST run for *P*: a process's output
  and exit callbacks, a hook function or watcher it adds (spec/input/settings-hooks-modes.md#R88),
  a thread it starts, a prompt's answer that arrives after it returned. Each such request
  MUST carry *P* (the host knows it: it recorded the process as started for *P*), and the
  host MUST NOT take the command's package, the owner's init file, as proof that the
  request is the owner's (spec/security/principals.md#R38, the inversion). Where that
  cannot be carried, the continuation MUST NOT be left: the request that would leave it
  (`process-start` with callbacks, `add-hook`) is refused for *P*.
- **R101.** A buffer's mode line MUST show the job a package says works for that buffer
  (`BufferJob`), else the newest running progress reporter with a message that is for no
  buffer or for that buffer: one whose job is for a buffer
  (`ProgressReporter::set_buffer`, Agda checking a file) MUST NOT show on another
  buffer's mode line.

## 5. State and persistence

In memory: the command table (spec, handler, package), the natives a Lisp command
shadowed (put back at `reload-init`), the set of commands that evaluate code, the prefix
argument, the state kept for the next command (`Keep`: prefix, goal column, kill, yank),
the undo group of the running command, the depth of nested native commands, the live
invokes in the host (command, class, buffer, root, parent, depth, deadline, request served,
hook, principal), the background invokes, and the progress reporters. Nothing here is
written to disk. At `reload-init` every Lisp command is removed and the natives it shadowed
come back (`forget_lisp`).

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `unknown-command` | `no command NAME` | R31, R3, a `run-command` of an unknown name |
| `effect-denied` | `CALLER is declared C and may not run NAME, which is E` | R11 |
| `effect-denied` | `NAME is external, and the Lisp command that ran the command that runs it is declared C` | R12 |
| `effect-denied` | `CALLER may not run NAME in the minibuffer: it holds a question only the owner answers` | R16 |
| `effect-denied` | `PEEK is declared pure and may not edit, which is reversible` (the batch form) | R13 |
| `effect-denied` | `P may not accept a prompt it did not open` | a principal accepting another's prompt |
| `not-current` | `NAME was to run in buffer B, but a prompt is open in buffer M` | R61 |
| `not-running` | `run-command for invoke I, which is not running` | R60 |
| `too-deep` | as R63 | R63 |
| `bad-message` | `run-command inside a native command` | R62 |
| `cancelled` | (runtime's) | R52, R64 |
| `stale` | (batch refused) | R47 |
| `quit` | `Quit` | `C-g` answered a Lisp prompt |
| `no-lisp` | `CMD needs the Lisp runtime (NAME is not defined)`, `CMD needs the Lisp runtime, which is not running` | R37, a Lisp command with no runtime |
| `bad-key` | `digit-argument needs a digit key` | R21 |
| `control-error` | the body's error text | R29 |
| `bad-input` | as R71 | R71 |
| `bad-message` | (decoder's) | R76, a prefix argument outside `i64` or not an integer |
| `lisp-dead` | `the Lisp runtime is not running` | R82 |
| `busy` | `64 Lisp commands are still running; C-g stops them` | R83 |
| `bad-input` | `a command's name is 1 to 200 visible characters, without spaces` | R92 |
| `not-allowed` | `P may not redefine NAME, which Q defined` | R94 |
| `bad-input` | `65536 commands are defined from Lisp already` | R95 |
| `bad-message` | `prefix-arg out of range` | R96 |

After any error of this table the command loop MUST be *idle* (R80) and R85 holds.

## 7. Security

A command acts for the principal that runs it: the owner for keys and init files; a
guarded package (use-package, `--package`, `elisp-package`) or the remote-control client
otherwise (SEC-0091). Such a principal runs only what it may (`principal_may_run`), and
the commands it runs run as it. Effect classes bound what a Lisp command can make the core
do (R11 to R14, R16); a native command's class is checked only after the fact, and a
violation is recorded, not refused (R15, R73). Code from
remote control never reaches a command that evaluates code (R6). Untrusted input reaching
this part: command names and arguments in `run-command` (looked up, never evaluated by the
core), the invoke's `done` (an unknown id is ignored), and floods of requests, bounded by
R45's per-message deadline check and the 8-deep chain (R63).

By attacker (docs/threat-model.md):

- **A guarded package** (its commands, hooks, timers and advice) runs only what its
  principal may (R86), held to its declared class through any chain (R87), never an
  evaluating, quitting or grant-changing command (R88), and cannot lengthen the budget
  (R89) or start more than R83's invokes. A count it passes is bounded by R76 to R79 and
  R96. It cannot take over a name the owner or another package defined (R94), name a
  command so that it draws as another (R92), or flood the command table (R95) or the
  panels that show docstrings (R93). Who may bind its commands to keys is
  spec/input/keymaps.md#R90 to R98.
- **The remote-control client** runs through the same checks (R86, R88) and through
  spec/platform/remote-control.md R28; it hears only whether a command was done.
- **A web page or a terminal program** with the keyboard runs no edom command except its
  part's pass-through (spec/keymaps.md R30); it cannot type a prefix argument for edom.

R86, R88, R92 and R98 are tested with the principal named inside the core
(`run_command_for_invoke_by`, `lisp_may_define_command` with a package's name); R94 has a
host test (`principal_tests::a_guarded_package_redefines_no_command_of_the_owners`) and a
Racket one, and R11, R45, R63 and R90 cross the host; the others do not (D-C2).

## 8. Performance

- A key that runs a native command sends nothing to the Lisp and runs within the frame on
  the editor thread; nothing of R45 to R49 is on its path.
- A Lisp command holds the input loop at most its budget (4 ms by default) plus one
  request: `lisp-host/tests/fake_peer.rs::a_slow_command_returns_at_the_budget_not_when_a_late_timer_fires`,
  `lisp-host/tests/fake_peer.rs::a_flood_of_queries_cannot_hold_invoke_past_its_deadline`.
- Keystroke-to-pixel with Lisp in the loop is the latency bench's (`bench/`, recorded in
  `docs/design/measurements.md`); `tests/integration/tests/lisp_command_latency.rs`
  measures a Lisp command's round trips.
- **R90.** `Session::pump` MUST return within its slice (4 ms, `DEFAULT_PUMP_SLICE`) plus
  the time of one request it is serving, whatever the runtime sends; a native command a
  `run-command` runs is that one request and is itself held to R79.
- **R91.** No native command handler MUST run longer than 50 ms on the editor thread
  (editor's monotonic clock, release build) for input of the sizes edom bounds (buffers
  under the long-line limits, counts under R78); work that can take longer MUST go to a
  thread or a job with a `CancelToken` (`ProgressReporter`).

## 9. Conformance

| Rule | Test |
|---|---|
| R1, R3 | `core/tests/editor.rs::bindings_resolve_at_lookup_time` |
| R2 | `core/tests/editor.rs::a_command_is_defined_with_the_builder_keys_and_all` |
| R4 | `lisp-host/tests/protocol3.rs::a_native_command_cannot_be_redefined_from_lisp`, `lisp/runtime/tests/client-test.rkt::"registrations are forwarded with effect, doc and source"` |
| R5 | `lisp/control/tests/control-test.rkt::"define-command registers name, effect, docstring and source"`, `lisp/control/tests/control-test.rkt::"define-command checks its syntax at expansion time"` |
| R10, R11 | `lisp-host/tests/protocol3.rs::run_command_and_create_buffer_are_held_to_the_callers_effect_class`, `tests/integration/tests/protocol3.rs::a_command_declared_local_cannot_run_one_that_edits` |
| R13 | `lisp-host/tests/protocol3.rs::a_batch_is_held_to_its_invokes_effect_class` |
| R15, R73 | `core/tests/editor.rs::a_native_commands_edits_are_held_to_its_declared_class` |
| R14 | `tests/integration/tests/hooks_modes.rs::a_hooks_functions_have_its_buffer_current_edit_it_and_run_commands` |
| R20, R21, R22, R23 | `core/tests/editor.rs::the_prefix_argument_reaches_the_next_command`, `core/tests/editor.rs::the_prefix_argument_is_handed_to_lisp_and_cancelled_by_quit` |
| R24 | `core/tests/editor.rs::the_prefix_argument_is_handed_to_lisp_and_cancelled_by_quit` (`last_key`, `prefix_arg`) |
| R25 | `core/src/editor.rs::tests::prefix_keys_wait_and_remote_commands_are_handed_back`, `tests/integration/tests/lisp.rs::a_prefix_argument_reaches_a_control_lisp_command`, `tests/integration/tests/lisp.rs::a_prefix_argument_reaches_an_elisp_command` |
| R26, R27, R28 | `lisp/control/tests/control-test.rkt::"a command with arguments takes them, or reads them as #:interactive says"`, `lisp/control/tests/control-test.rkt::"the interactive codes f, F, D, c, d, i and N read what Emacs's do (decision 0095)"` |
| R29 | `lisp/control/tests/control-test.rkt::"errors in a command body are reported with kind control-error"` |
| R32 | `core/tests/editor.rs::a_command_run_by_another_keeps_the_message` |
| R35 | `core/src/editor.rs::tests::typing_inserts_and_undo_reverts_in_order`, `core/src/editor.rs::tests::batches_with_one_invoke_id_undo_together`, `tests/integration/tests/protocol3.rs::a_lisp_command_runs_a_native_command_and_undo_takes_both_back_at_once`, `tests/integration/tests/protocol3.rs::a_lisp_command_runs_commands_of_both_lisp_front_ends_as_one_undo_step`, `lisp-host/tests/protocol3.rs::a_lisp_command_runs_lisp_commands_and_all_of_it_is_one_undo_step` |
| R38 | `lisp-host/tests/fake_peer.rs::done_with_an_error_fails_the_command_and_shows_the_message` |
| R40, R41 | `tests/integration/tests/hooks_modes.rs::post_command_hook_runs_once_a_command_and_not_for_what_its_functions_run` |
| R45, R46 | `lisp-host/tests/fake_peer.rs::a_slow_command_goes_to_the_background_and_typing_continues`, `lisp-host/tests/fake_peer.rs::a_background_command_that_fails_later_is_reported_by_pump`, `lisp-host/tests/fake_peer.rs::a_background_command_that_finishes_replaces_its_notice`, `lisp-host/tests/fake_peer.rs::a_flood_of_queries_cannot_hold_invoke_past_its_deadline`, `tests/integration/tests/lisp.rs::a_command_over_budget_does_not_block_input` |
| R48 | `lisp-host/tests/protocol3.rs::a_command_that_prompts_returns_at_once_with_its_prompt_open`, `tests/integration/tests/protocol3.rs::a_command_that_prompts_leaves_its_prompt_open_for_the_user` |
| R49, R51, R52 | `lisp-host/tests/fake_peer.rs::keyboard_quit_cancels_a_command_running_in_the_background`, `lisp-host/tests/protocol3.rs::a_nested_lisp_command_cannot_hold_the_host_and_cancel_ends_the_whole_chain`, `tests/integration/tests/protocol3.rs::a_nested_command_that_never_ends_goes_to_the_background_and_c_g_stops_it`, `lisp/runtime/tests/protocol3-test.rkt::"cancelling the command a key ran stops the command it is running, inside out"`, `lisp/runtime/tests/tree-test.rkt::"cancel stops a running command and one that has not started"`, `lisp/runtime/tests/tree-test.rkt::"a command blocked on a reply can be cancelled"` |
| R50 | `core/tests/editor.rs::the_prefix_argument_is_handed_to_lisp_and_cancelled_by_quit` (prefix and `Quit`) |
| R53 | `core/src/progress.rs::tests::a_token_runs_what_hangs_on_it_once_unless_taken_off`, `core/tests/progress.rs::c_g_cancels_the_job_of_the_command_just_run_and_the_mode_line_shows_it`, `core/tests/progress.rs::a_job_started_outside_a_command_is_the_editors_and_c_g_leaves_it` |
| R54 | `core/tests/progress.rs::a_lisp_commands_reporter_is_done_when_its_invocation_ends` |
| R60, R64 | `lisp-host/tests/protocol3.rs::a_command_that_ends_before_its_nested_command_leaves_nothing_waiting`, `lisp/runtime/tests/protocol3-test.rkt::"an invoke for a run-command nobody waits on any more is answered, not run"` |
| R61 | `tests/integration/tests/hooks_modes.rs::a_hooks_functions_have_its_buffer_current_edit_it_and_run_commands` |
| R62 | `lisp-host/tests/protocol3.rs::a_native_command_run_from_lisp_joins_the_undo_step_of_the_lisp_command` |
| R63 | `lisp-host/tests/protocol3.rs::lisp_commands_nest_up_to_the_limit_and_no_deeper`, `lisp/runtime/tests/protocol3-test.rkt::"commands nest several deep, and an inner failure is the outer command's to handle"` |
| R66 | `lisp/runtime/tests/protocol3-test.rkt::"run-command flushes queued edits first, runs the command, and the next batch is based on its revision"` |
| R67 | `lisp-host/tests/protocol3.rs::a_command_that_prompts_returns_at_once_with_its_prompt_open` |
| R70 | `core/tests/minibuffer.rs::describe_command_reports_effect_source_keys_and_documentation` |
| R71, R72 | `tests/integration/tests/lisp_prompts.rs::describe_function_shows_a_lisp_function_and_tab_moves_between_links` |

Rules no test checks yet:

- R6 is checked by the remote-control tests for `eval`, not for a command marked with
  `.evaluates()` in general.
- R12 (a nested native `external` command under a weaker Lisp caller).
- R16 (run-command in an owner-only prompt) has no test of its own named here.
- R30 (`M-x` passes its prefix argument) has no direct test found.
- R36's order of after-command work.
- R33 is the files part's to test.
- R37's `no-lisp` failure.
- R47 (`stale` for a background batch) is covered by the protocol tests of `base`, not by a
  test of a background command.
- R74, R75.
- R65 (`original`) is checked through advice (spec/settings-hooks-modes.md), not alone.

### Rules added in the hardening pass

| Rule | Test |
|---|---|
| R81 | `lisp-host/tests/fake_peer.rs::done_for_a_background_invoke_arriving_during_a_later_invoke_completes_the_older_one`, `lisp-host/tests/fake_peer.rs::a_malformed_done_with_an_id_fails_that_invoke` |
| R82 | `lisp-host/tests/fake_peer.rs::peer_disconnect_mid_invoke_fails_it_and_marks_the_host_dead`, `lisp-host/tests/fake_peer.rs::background_invokes_fail_when_the_peer_goes_away` (not the open prompt or the undo group) |
| R84 | `core/tests/emacs_keys.rs::kill_line_kills_the_rest_the_line_break_or_n_lines` (`M-- C-k` twice joins) |
| R86 | `core/tests/principals.rs::other_commands_are_refused_and_the_owners_run`, `core/tests/principals.rs::a_timer_runs_only_its_starters_own_function`, `core/tests/principals.rs::only_the_principal_that_opened_a_prompt_accepts_it_and_its_action_runs_as_that_one` |
| R77 | `core/src/font.rs::tests::a_huge_prefix_argument_scales_text_to_the_limit_without_wrapping` |
| R78 | `core/tests/editor.rs::a_count_too_large_to_insert_is_refused_before_anything_is_made` (evil's cut: `MAX_PASTE_REPEAT`, unchecked by a test here) |
| R79 | `core/tests/pdf.rs::a_huge_count_on_a_search_repeat_takes_one_round_of_the_matches`, `core/tests/evil.rs::a_huge_count_on_ap_stops_at_the_last_paragraph` (one loop each; the others by reading) |
| R90 | `lisp-host/tests/fake_peer.rs::a_flood_of_queries_cannot_hold_invoke_past_its_deadline`, `lisp-host/tests/fake_peer.rs::a_peer_that_never_reads_replies_cannot_block_the_host` |

| R88 | `core/tests/principals.rs::only_the_owner_changes_what_is_trusted_and_granted` (grant, trust, quit, restart and reload commands, `external` granted) |

Untested (10): R76, R77, R78, R79, R80, R83, R85, R87, R89, R91 (R80 as a whole; its
*waiting* → background edge is
`lisp-host/tests/fake_peer.rs::a_slow_command_goes_to_the_background_and_typing_continues`).

### Rules added in the second hardening pass (2026-11-21)

| R92 | `core/tests/principals.rs::a_guarded_package_takes_over_no_other_principals_command_or_mode`, `core/src/unicode.rs::confusable_tests::a_name_that_draws_as_another_is_confusable` |
| R94 | `core/tests/principals.rs::a_guarded_package_takes_over_no_other_principals_command_or_mode`, `lisp-host/src/host.rs::principal_tests::a_guarded_package_redefines_no_command_of_the_owners`, `lisp/control/tests/principals-test.rkt::"a guarded package does not take over another principal's command"` |

Untested: R93, R95, R96.

### Rules added in the third hardening pass (2026-11-22)

| Rule | Test |
|---|---|
| R97 | `core/tests/principals.rs::undo_and_redo_by_another_principal_leave_an_owner_only_buffer_alone` (the refusal; the replayed transaction's source is still `native`, see Divergences) |
| R98 | `core/tests/principals.rs::a_guarded_packages_command_is_shown_with_its_package` (the label; marginalia's `M-x` annotation shows it, `describe-key` names the package already; which-key, `describe-function` and `where-is` do not yet) |
| R99 | `lisp-host/src/host.rs::principal_tests::a_guarded_package_takes_no_name_a_removal_freed` (through the host) |
| R100 | `tests/integration/tests/boundary.rs::work_the_owners_code_leaves_in_a_guarded_chain_keeps_the_chain` |
| R101 | `core/tests/progress.rs::a_job_for_a_buffer_shows_only_on_its_mode_line` |
| R99 (removed stubs) | `core/tests/use_package.rs::a_removed_stubs_name_stays_reserved` |

### Regressions

- Kills were not joined across `C-u`, digits and `M--` between them (549fa2c5): R84.
- Native commands were not held to their declared class after they ran (4d4a2c58): R73.
- A guarded package's timer ran another principal's function, and commands ran as the
  owner below a guarded caller (8b85bfc3, SEC-0091): R86.
- Remote control ran evaluating commands (b9680c86, SEC-0088): R6, R88.
- A slow Lisp command held the keyboard past its budget under a flood of queries
  (fake_peer tests, decision E-series in `docs/design/decisions/lisp-host.md`): R45, R90.

### Tests to tag

These tests check a rule of this file but carry no `spec: input/commands#Rn` comment (test file: test (rules)):

- `core/src/editor.rs`: `prefix_keys_wait_and_remote_commands_are_handed_back` (R25), `typing_inserts_and_undo_reverts_in_order` (R35), `batches_with_one_invoke_id_undo_together` (R35).
- `core/tests/editor.rs`: `bindings_resolve_at_lookup_time` (R1, R3), `a_command_is_defined_with_the_builder_keys_and_all` (R2), `the_prefix_argument_reaches_the_next_command` (R20, R21, R22, R23), `the_prefix_argument_is_handed_to_lisp_and_cancelled_by_quit` (R20, R21, R22, R23), `the_prefix_argument_is_handed_to_lisp_and_cancelled_by_quit` (R24), `the_prefix_argument_is_handed_to_lisp_and_cancelled_by_quit` (R50).
- `core/tests/minibuffer.rs`: `describe_command_reports_effect_source_keys_and_documentation` (R70).
- `core/tests/progress.rs`: `c_g_cancels_the_job_of_the_command_just_run_and_the_mode_line_shows_it` (R53), `a_job_started_outside_a_command_is_the_editors_and_c_g_leaves_it` (R53), `a_lisp_commands_reporter_is_done_when_its_invocation_ends` (R54).
- `lisp-host/tests/fake_peer.rs`: `done_with_an_error_fails_the_command_and_shows_the_message` (R38), `a_slow_command_goes_to_the_background_and_typing_continues` (R45, R46), `a_background_command_that_fails_later_is_reported_by_pump` (R45, R46), `a_background_command_that_finishes_replaces_its_notice` (R45, R46), `a_flood_of_queries_cannot_hold_invoke_past_its_deadline` (R45, R46), `keyboard_quit_cancels_a_command_running_in_the_background` (R49, R51, R52).
- `lisp-host/tests/protocol3.rs`: `a_native_command_cannot_be_redefined_from_lisp` (R4), `run_command_and_create_buffer_are_held_to_the_callers_effect_class` (R10, R11), `a_batch_is_held_to_its_invokes_effect_class` (R13), `a_lisp_command_runs_lisp_commands_and_all_of_it_is_one_undo_step` (R35), `a_command_that_prompts_returns_at_once_with_its_prompt_open` (R48), `a_nested_lisp_command_cannot_hold_the_host_and_cancel_ends_the_whole_chain` (R49, R51, R52), `a_command_that_ends_before_its_nested_command_leaves_nothing_waiting` (R60, R64), `a_native_command_run_from_lisp_joins_the_undo_step_of_the_lisp_command` (R62), `lisp_commands_nest_up_to_the_limit_and_no_deeper` (R63), `a_command_that_prompts_returns_at_once_with_its_prompt_open` (R67).
- `lisp/control/tests/control-test.rkt`: `"define-command registers name, effect, docstring and source"` (R5), `"define-command checks its syntax at expansion time"` (R5), `"a command with arguments takes them, or reads them as #:interactive says"` (R26, R27, R28), `"the interactive codes f, F, D, c, d, i and N read what Emacs's do (decision 0095)"` (R26, R27, R28), `"errors in a command body are reported with kind control-error"` (R29).
- `lisp/runtime/tests/client-test.rkt`: `"registrations are forwarded with effect, doc and source"` (R4).
- `lisp/runtime/tests/protocol3-test.rkt`: `"cancelling the command a key ran stops the command it is running, inside out"` (R49, R51, R52), `"an invoke for a run-command nobody waits on any more is answered, not run"` (R60, R64), `"commands nest several deep, and an inner failure is the outer command's to handle"` (R63), `"run-command flushes queued edits first, runs the command, and the next batch is based on its revision"` (R66).
- `lisp/runtime/tests/tree-test.rkt`: `"cancel stops a running command and one that has not started"` (R49, R51, R52), `"a command blocked on a reply can be cancelled"` (R49, R51, R52).
- `tests/integration/tests/hooks_modes.rs`: `a_hooks_functions_have_its_buffer_current_edit_it_and_run_commands` (R14), `post_command_hook_runs_once_a_command_and_not_for_what_its_functions_run` (R40, R41), `a_hooks_functions_have_its_buffer_current_edit_it_and_run_commands` (R61).
- `tests/integration/tests/lisp.rs`: `a_prefix_argument_reaches_a_control_lisp_command` (R25), `a_prefix_argument_reaches_an_elisp_command` (R25), `a_command_over_budget_does_not_block_input` (R45, R46).
- `tests/integration/tests/lisp_prompts.rs`: `describe_function_shows_a_lisp_function_and_tab_moves_between_links` (R71, R72).
- `tests/integration/tests/protocol3.rs`: `a_command_declared_local_cannot_run_one_that_edits` (R10, R11), `a_lisp_command_runs_a_native_command_and_undo_takes_both_back_at_once` (R35), `a_lisp_command_runs_commands_of_both_lisp_front_ends_as_one_undo_step` (R35), `a_command_that_prompts_leaves_its_prompt_open_for_the_user` (R48), `a_nested_command_that_never_ends_goes_to_the_background_and_c_g_stops_it` (R49, R51, R52).

## 10. Divergences

- **No raw prefix argument.** Emacs distinguishes `C-u` (raw `(4)`) from `4`; edom passes
  one integer, so `P` and `(prefix-arg)` give `4` for `C-u`, and a command cannot tell
  `C-u` from `M-4`. `docs/reference/lisp-api.md` calls `P` "the raw prefix argument".
- **No `pre-command-hook`.** Emacs runs one; edom has only `post-command-hook` (R41).
- **Counts that make text (R78)** Resolved: `crate::unicode::repeated` refuses a count past
  64 MiB for `self-insert-command`, `newline`, `just-one-space`, `open-line` and
  `insert-char`; evil's visual paste is cut by `MAX_PASTE_BYTES` as `p` is.
- **The text scale's prefix argument (R77)** Resolved: `font.rs`'s `scaled` computes in `i64`,
  saturating, and the setters clamp.
- **The PDF search repeat (R79)** Resolved: the count was already taken as at most 100000
  (`pdf::count`), so the loop was bounded; a count past the number of matches now takes one
  round of them plus the remainder (`core/src/pdf/mod.rs`).
- **No bound on live invokes (R83).** `LispHost::live` and `background`
  (`lisp-host/src/host.rs:139`, `lisp-host/src/host.rs:152`) grow with every Lisp command
  started while others run; the runtime queues them.
- **Resolved (security round 2): remote control with `external` ran any non-evaluating
  command (R88).** The grant and trust commands and those that quit, restart or reload
  edom are refused to every principal but the owner (`owner_only_command`,
  `core/src/principal.rs`), remote control's `run` before any question.
- **Second pass (2026-11-21): command names are unchecked (R92).** Resolved (security round 3, SEC-0133), reproduced: `Editor::lisp_may_define_command`, which the host asks before `define_lisp_command`, refuses a name of more than 200 characters or with white space, control or hiding characters. Tested: `core/tests/principals.rs::a_guarded_package_takes_over_no_other_principals_command_or_mode`. As first found: `define-command`'s
  `name` is taken as any string (`protocol/src/message.rs:2592`,
  `lisp-host/src/host.rs:1423`); empty names, names with spaces, newlines, bidirectional
  overrides and zero-width characters are defined and listed by `M-x`.
- **Second pass: docstrings are unbounded and uncleaned (R93).** In part (security round 3, SEC-0133): `define_lisp_command` cuts a docstring to 64 KiB at a character; the cleaning of the line shown is still open. As first found: `doc` is stored as sent
  (`lisp-host/src/host.rs:1452`, `core/src/editor.rs:1252`) and its first line drawn by
  which-key as is (`core/src/which_key.rs:273`); faces bound theirs
  (`FACE_DOC_MAX`, `core/src/faces.rs:499`), commands do not.
- **Second pass: a guarded package takes over the owner's commands and modes (R94).** Resolved (security round 3, SEC-0133), reproduced: the host refuses a guarded package's `define-command` of another principal's Lisp command (`lisp_may_define_command`), the runtime's `register-command!` likewise, and `define_lisp_mode` and `define_lisp_major_mode` another principal's mode, with R94's `not-allowed` and message (spec/lisp/control-library.md R119 says `effect-denied`; this file's kind is the one met). Tested: `core/tests/principals.rs::a_guarded_package_takes_over_no_other_principals_command_or_mode`, `lisp-host/src/host.rs::principal_tests::a_guarded_package_redefines_no_command_of_the_owners`. As first found: The
  host refuses only native names (`lisp-host/src/host.rs:1439`);
  `define_lisp_command` replaces any Lisp command whoever defined it
  (`core/src/editor.rs:1271`), and the runtime's table follows (`register-command!`,
  `lisp/runtime/api.rkt:1091`). `define_lisp_mode` and `define_lisp_major_mode` refuse
  only a native mode (`core/src/mode.rs:767`, `core/src/major_mode.rs:730`). A guarded
  package that defines `my-upcase` (an init file's command bound to `C-c u`) makes the
  owner's `C-c u` run its code, and then may bind it anywhere in its layers (R90 counts
  the command as its own).
- **Second pass: no bound on Lisp commands (R95).** Resolved (security round 3, SEC-0133), untested: a new name past 65536 Lisp commands is refused (`LISP_COMMANDS_MAX`). As first found: `define_lisp_command`
  (`core/src/editor.rs:1252`) inserts without a count; minor and major modes are bounded
  (`LISP_MODES_MAX`), commands are not.
- **Second pass: `i64::MIN` reaches commands (R76, R96).** `run-command`'s and `invoke`'s
  `prefix-arg` are read with `opt_int` (`protocol/src/message.rs:1195`, used at
  `protocol/src/message.rs:2850`), which takes every `i64`; neither the host
  (`lisp-host/src/host.rs:1807`) nor `run_with` refuses `i64::MIN`, so R76's "MUST be
  refused" is not met and a command that negates the count relies on its own
  `saturating_neg`.

### Found in the third hardening pass (2026-11-22)

- **A guarded package's undo walks back the owner's buffer (R97).** Resolved in part (fourth round): `undo`, `redo`, `undo_goto` and so the commands that use them (`undo`, `redo`, `evil-undo`, `evil-redo`, the visualizer's moves) check every transaction of the steps they would replay with `refuse_others_edit` first (`Editor::replay_allowed`) and return `effect-denied` with nothing changed. Left: the replayed transaction is still logged with `source: native`. As found: `undo`, `redo`,
  `evil-undo` and `evil-redo` are in `EDITS_ONLY` (`core/src/principal.rs:73-74`,
  `:139-140`). `undo_step` and `redo_step` (`core/src/editor.rs:3407-3421`, `:3426-3440`)
  apply each step through `replay` (`core/src/editor.rs:3496-3548`), which writes the
  buffer directly and never calls `refuse_others_edit` (`core/src/editor.rs:990`; it is
  called only from `Editor::edit`, `:3003`, and `apply_batch`, `core/src/batch.rs:323`).
  So a guarded package's `(run-command "undo")`, or remote control's `run undo`, in a
  rebase list where the owner wrote `drop` puts `pick` back (or redoes a `drop` he undid),
  and git then runs the list. The replayed transaction is logged with `source:
  TxnSource::Native` (`core/src/editor.rs:3529`) whoever ran it. Found by reading.
- **Look-alike command names (R98; R92's example not met).** Resolved in part (fourth round): `lisp_may_define_command` refuses a name that mixes Latin letters with a look-alike of another script or holds a fullwidth or mathematical Latin letter (`crate::unicode::confusable_name`); marginalia's annotation of a guarded package's command starts with `[PACKAGE]` (`Editor::command_guarded_label`). Left: which-key's entries, `describe-function` and `where-is` show no label. As found: `lisp_may_define_command`
  (`core/src/editor.rs:1402-1415`) refuses white space, control and hiding characters
  only; a name with a Cyrillic or Greek look-alike letter is defined, and marginalia's
  annotation of a command (`packages/marginalia/src/lib.rs:337-367`) shows its keys,
  class and docstring, not its package. Found by reading.
- **Rechecked:** R92's and R95's fixes are there (`core/src/editor.rs:1402-1429`,
  `LISP_COMMANDS_MAX` `:137`); R93's cleaning and R96's `i64::MIN` are still open (no
  `i64::MIN` check in `protocol/src/message.rs`, `lisp-host/src/host.rs` or
  `core/src/editor.rs`).

### Ninth hardening pass (2026-11-24)

- **D-C1. A name a removal frees is any package's to take (R99, R94; medium).**
  `lisp_may_define_command` refuses only a Lisp command that exists and is another's
  (`core/src/editor.rs:1486-1496`: no command, `Ok`), and the host refuses only a native
  command that exists (`lisp-host/src/host.rs:2049-2058`). A removal leaves the name free
  and its bindings in place (`remove_command`'s "Its key bindings stay",
  `core/src/editor.rs:1388-1390`): a native package disabled (`package_take_back`,
  `core/src/package/mod.rs:944-956`, which unbinds only the bindings it made itself), a
  mode taken back (`core/src/mode.rs:660-665`, `core/src/major_mode.rs:677`), and
  `control-eval-register` when the owner's runtime ends while the sandbox runs on
  (`core/src/evil/expression.rs:327-329`; spec/input/evil.md D-E5). A guarded package that
  then defines the name gets the owner's own bindings to it (from his init file) and the
  core's calls to it (`then_run_lisp(control-eval-register, ...)` hands it the text the
  owner typed at `=`). The command runs as the package (its principal comes from its
  package), so no right is gained, but the owner's key runs code he did not choose, and
  the expression register sends it his text. Found by reading.
- **D-C2. Principal tests that do not cross the host (R86, R88, R92, R98; test does not
  cross the boundary).** Their tests (`core/tests/principals.rs`) name the principal in the
  call to the core (`run_command_for_invoke_by(..., Some(PKG), ...)`,
  `set_remote_control_serving(true)` before `run_command_with_args`) or the package in
  `lisp_may_define_command`, so how the host resolves a request's principal (a claimed
  package, the live invoke, the sandbox's floor; `lisp-host/src/host.rs:1790-1806`) is not
  exercised; the eighth pass's hole was there (spec/security/principals.md D23). R86's
  timer case and R88's trust commands are reached by remote control only through
  `set_remote_control_serving`, not the socket. Found by reading.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D-C1** Resolved: a command of the owner's, edom's or a native package's that is removed
  leaves its name reserved (`Editor::freed_names`, from `remove_command` and a Lisp
  package's commands kept aside); a guarded package's `define-command` of it, or of a name
  the core calls with the owner's text (`command_evaluates`, `control-eval-register`), is
  refused `not-allowed` ("P may not redefine NAME, which Q defined"). The owner's code
  takes its own name back.
- **D-C2** Resolved in part: R86, R87, R88, R92 and R98 have tests through the host
  (`lisp-host/src/boundary_tests.rs::a_guarded_packages_invoke_and_what_it_runs_are_the_packages`,
  `::the_owners_commands_are_refused_to_a_guarded_package`, `::a_local_command_runs_nothing_external`,
  `::a_guarded_packages_command_is_labelled_and_no_look_alike`). Still to do through the
  boundary: R86's timer case and R88's trust commands through remote control's socket.

### Tenth pass (2026-11-24)

- **D-C3. An owner's command run for a guarded package leaves process callbacks that run
  as the owner (R100; spec/security/principals.md R38, D31; medium).** The runtime runs a
  Lisp command's code as its package (`lisp/runtime/client.rkt:1430`), the init file's for
  an owner's command, whoever ran it (R86 holds only inside the invoke, through the host's
  `Live::principal`). `process-start` records `(current-package)` with the callbacks
  (`lisp/runtime/client.rkt:1252-1253`), and each output or exit callback runs as that
  package (`:1309`), its batches, queries and prompts sent outside any invoke naming the
  init file. The host decides them by `principal_of` (`lisp-host/src/host.rs:1955`,
  `:2080`): a named owner package with no live invoke in the owner's runtime is the owner
  (`:550-553`). It knows better: it recorded the process as started for the package
  (`process_principals`, `:2806`), but uses that only for `process-send`, `-close` and
  `-kill`. So a guarded package granted the program runs an owner's command that starts
  it, and every later callback edits any buffer with no class (`apply_batch`, `:1972`),
  reads pages and opens prompts as the owner, on the output of a program the package
  chose the arguments of. What the callback does is the owner's code; how much this gives
  depends on the owner's init file (the default init defines no such command). The same
  holds for hooks (spec/input/settings-hooks-modes.md, tenth pass) and threads (principals
  D31). Found by reading.
- **D-C4. A use-package stub the init no longer declares is removed without reserving its
  name (R99; low).** `use_packages_init_loaded` drops such a stub with
  `self.commands.remove` (`core/src/package/use_package.rs:1184-1186`), not
  `Editor::remove_command`, so `note_freed` (`core/src/editor.rs:1408-1415`) never sees it;
  a key the owner's init still binds to that name (a `keymap-set` outside the declaration)
  then runs whatever guarded package defines a command of that name next. Settings have no
  freed names at all (spec/security/principals.md R68, D40). Found by reading (the part of
  this pass that read the changed code).
- **Rechecked, holds:** R86 through `run-command` (the host's `Live::principal` is taken
  from the request, else the command's package, `lisp-host/src/host.rs:1772-1776`,
  `:1804-1806`); a command left running in the background keeps its `Live` and so its
  principal until `done`; a use-package stub's command runs for the principal that ran the
  stub (`lisp-host/src/session.rs:1092-1101`, `deferred_principal` in
  `lisp-host/src/host.rs:723-731`).

### Round 10 (2026-11-25)

- **D-C3** Resolved (SEC-0167): process callbacks, hook functions, timers and threads the
  command's code leaves keep its chain ([principals](../security/principals.md) R66).
  Tested by R100's test.
- **D-C4** Resolved: a stub the init no longer declares is removed with its name kept in
  `freed_names` (as `use-package`'s). Tested by its test above.
