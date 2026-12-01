# The Lisp runtime process

## 1. Scope

This file specifies the Lisp runtime as a process and the host that runs it: how the host
starts the Racket child, the handshake, how init files and packages are loaded, how an
`invoke` is run within its budget, what happens when it overruns (the background), how
commands are cancelled, how hooks' functions run as invokes, which threads the runtime has
and which principal and guard each piece of Lisp code runs under, what is fatal to the
connection, and how a dead runtime is replaced.

The bytes on the wire (framing, the s-expression subset, every message and field, error
kinds, version history) are specified by [`docs/reference/protocol.md`](../../reference/protocol.md),
which is normative for them; this file specifies the semantics around them and cites its
sections as `protocol §N`.

Not here:

- the control Lisp as a language and its library:
  [control-language.md](control-language.md), [control-library.md](control-library.md);
- elisp-lite: [elisp-lite.md](elisp-lite.md);
- what a package is, how use-package fetches and trusts one, what the guard grants and how
  a grant is asked for: [../packages-system/packages.md](../packages-system/packages.md)
  (this file says only *which* guard runs *when*);
- the effect classes' meaning and the core's checks of them (protocol §8), the undo log,
  and the editor's own commands.

## 2. Terms

- **Host**: the Rust side, `edom_lisp_host::LispHost` in `lisp-host/`, owned by a
  `Session`. **Runtime**: the Racket child process running `lisp/runtime/main.rkt`.
- **Editor thread**: the thread that owns `edom_core::Editor` and calls `LispHost::invoke`,
  `pump`, `resume`, `send_hooks`.
- **Root**: the repository root, canonicalised; `<root>/lisp` holds the collections
  `runtime`, `control`, `elisp-lite`, `init`.
- **Init files**: the files passed as `--init`, loaded with the owner's rights: edom's
  `lisp/init/main.rkt` and the owner's `~/.edom/init.rkt` (decision 0035).
- **Guarded package**: a file passed as `--package`, a store package loaded through
  `load-package`, or the confined principal `remote-control` (SEC-0070, SEC-0071, 0070).
- **Package name** of a file: its path relative to the root with `/` separators when it is
  inside the root, else its complete path (`lisp/runtime/source-path.rkt`
  `source-file-string`, `lisp-host/src/host.rs` `package_name`).
- **Invoke**: one `invoke` message and its one `done`. **Foreground invoke**: the one
  `LispHost::invoke` or `resume` is waiting for. **Background invoke**: one whose budget
  ran out before its `done`. **Prompting invoke**: one that opened a
  `read-from-minibuffer` and whose budget is suspended. **Hook run**: an invoke id the host
  makes for one run of a hook's functions (protocol 16). **Nested invoke**: one the host
  sends to serve a `run-command` of a Lisp command.
- **Budget**: `HostConfig::invoke_budget`, a duration on the editor's monotonic clock
  (`std::time::Instant`); default 4 ms.
- **Command thread**: a Racket thread the runtime makes for one command, hook run, process
  callback, package load or the init files. **Invoke loop**: the Racket thread running
  `client-run`. **Reader thread**: the one Racket thread reading the socket.
- **Parked**: a command thread waiting for the owner's answer to a prompt, having given its
  turn back to the invoke loop (decision 0075).

## 3. Interface

### Rust (`edom_lisp_host`)

| Item | Contract |
|---|---|
| `HostConfig { root, racket, init_files, packages, owner_dir, owner_files, owner_cache, startup_timeout, invoke_budget, sandbox }` | How to start the runtime. `HostConfig::new(root)`: `racket` = `"racket"` (looked up on `PATH`), no init files (the runtime then loads its default), `startup_timeout` 60 s, `invoke_budget` 4 ms, no sandbox. `with_owner_init` sets `init_files` to `[<root>/lisp/init/main.rkt, owner init]` and the owner's directory and checked files; `with_owner_cache` the compiled-form cache. |
| `LispHost::spawn(&config, &mut editor) -> Result<LispHost, HostError>` | `start` then `finish`. |
| `LispHost::start(&config) -> Result<StartingHost, HostError>` | Spawns the child and returns without waiting; the startup timeout runs from this call. |
| `StartingHost::finish(self, &mut editor)` | Accepts the connection and runs the handshake (R10 to R16). |
| `LispHost::from_stream(stream, &mut editor, timeout)` | The handshake over a connected stream; every package name is then accepted as known (test peers). |
| `LispHost::invoke(&mut editor, RemoteInvocation, budget) -> InvokeOutcome` | R20 to R26. |
| `InvokeOutcome::{Done, Failed(WireError), Background(InvokeId), Prompting(InvokeId)}` | How a foreground wait ended. |
| `LispHost::pump(&mut editor) -> Vec<(InvokeId, Result<(), WireError>)>` | R27, R28. Returns background and prompting invokes that ended since the last call. |
| `LispHost::resume(&mut editor) -> Vec<(InvokeId, InvokeOutcome)>` | R31. |
| `LispHost::send_hooks`, `send_process_events`, `send_settings`, `send_package_loads`, `send_answers` | Queue the notifications of R40 to R46 for the writer thread; never wait for the runtime. |
| `LispHost::cancel(id) -> bool`, `cancel_background() -> usize` | R33, R34. |
| `LispHost::{background, waiting, hook_runs, is_alive, is_ready, death_reason, runtime, protocol, child_pid, requests_served, messages_sent, drain_gc_pauses, set_waker, set_pump_slice, kill_processes, processes}` | Observers and knobs, as named. `set_waker`'s callback is called from the host's reader and writer threads and must not block. |
| `Session::{with_lisp, start_lisp, headless, with_host, key, run_command, pump, restart_lisp, reload_init, cancel_background, lisp_alive, background_commands, send_events}` | The unit the shell, bench and tests drive (R50 to R55). |
| `HostError::{Spawn, Exited, Handshake, Closed, Protocol}` | Section 6. |
| `LISP_DEAD = "lisp-dead"`, `NO_LISP = "no-lisp"` | Host-side error kinds; never on the wire. |
| `MAX_COMMAND_DEPTH = 8` | R37. |
| `DEFAULT_INIT = "lisp/init/main.rkt"`, `EXAMPLE_INIT = "lisp/examples/main.rkt"` | The default init file; the examples the tests and bench load after it and the app never does (decision 0129). |
| `sandbox::{Sandbox, available, command, resolve_racket, racket_roots, SANDBOX_EXEC}` | The Seatbelt spike (SEC-0108, R6). |
| `testing::{FakePeer, spawn_peer, wake_channel, pump_until_completed}`, binary `edom-fake-runtime` | Test support (decision E7). |

### Runtime command line

```
racket -U -S <root>/lisp <root>/lisp/runtime/main.rkt (--socket PATH | --socket-fd N)
       [--init FILE]... [--package FILE]...
       [--owner-dir DIR [--owner-file SHA:PATH]... [--owner-cache DIR]]
```

Exit status: 0 when the core closed the connection cleanly; 1 when the handshake fails, the
socket cannot be reached, or the connection ends on a protocol or I/O error; 2 for bad
arguments (missing `--socket`/`--socket-fd`, an option without a value, an unknown option,
`--socket-fd` not a non-negative integer, `--owner-file` not `HEX:PATH`).

### Racket (`runtime/client`, `runtime/main`)

`run-runtime in out init-files [packages]` runs one session and returns the close reason
(`#f` for a clean close). `connect-client`, `client-run`, `client-run-waiting!`,
`client-send-ready!`, `client-close!`, `current-invoke` and `exn:fail:edom` (with field
`kind`) are exported protected; Lisp code reaches the runtime only through the control
Lisp's and elisp-lite's libraries.

## 4. Behaviour

### Spawning

- **R1** The host MUST start the runtime as `<racket> -U -S <root>/lisp
  <root>/lisp/runtime/main.rkt --socket <path>` followed by `--init FILE` for each of
  `init_files` in order, `--package FILE` for each of `packages` in order, and, when
  `owner_dir` is set, `--owner-dir DIR`, one `--owner-file SHA:PATH` per checked file and
  `--owner-cache DIR` if set. It MUST remove every inherited environment variable whose
  name starts with `PLT` and MUST set `EDOM_ROOT=<root>` (SEC-0085).
- **R2** The socket MUST be `lisp.sock` in a fresh directory created exclusively with mode
  0700, named `edom-<pid>-<counter>-<nanos>`, under the system temporary directory, or
  under `/tmp` when the path would exceed 103 bytes. The socket file and its directory MUST
  be removed as soon as the one connection is accepted or startup fails.
- **R3** The child's stdin MUST be `/dev/null` (unsandboxed); its stdout and stderr MUST
  be forwarded to the host's stderr one line at a time prefixed `[lisp] `. They are not
  part of the protocol.
- **R4** Startup MUST poll `accept` and the child's exit every 2 ms until the startup
  deadline. A child that exits first MUST give `HostError::Exited(status)`; the deadline
  passing MUST give `HostError::Handshake("the runtime did not connect within ...")`; a
  missing executable MUST give `HostError::Spawn`.
- **R5** On every startup error, on `drop` of a `LispHost` or `StartingHost`, and as soon
  as the connection is found dead (R47), the host MUST kill the child with `SIGKILL` and
  reap it. There is no shutdown message.
- **R6** With `HostConfig::sandbox` set, the host MUST start `/usr/bin/sandbox-exec -p
  <profile> -D ... <racket> -U -S <root>/lisp <main.rkt> --socket-fd 0 ...` with the
  environment cleared to `HOME USER LOGNAME PATH TZ TZDIR LANG LC_ALL LC_CTYPE LC_MESSAGES
  LC_COLLATE LC_NUMERIC LC_TIME TERM SHELL` (each only if set), `HOME` replaced when
  `Sandbox::home` is set, `TMPDIR=<temp_dir>/` and `EDOM_ROOT`; the child's stdin MUST be
  one end of a `UnixStream::pair()` the host keeps the other end of, and `accept` MUST
  return at once (decision E10). The runtime MUST duplicate descriptor N, put `/dev/null`
  at N, and speak the protocol on the duplicate. Every sandbox path MUST be UTF-8, else
  `HostError::Spawn`. A session's sandbox of guarded packages (security/broker.md R62) is
  started so with `--sandboxed --id-base 1099511627776` and no `--init`; the runtime then
  allows guarded code in any language (R103), loads no default init file, and numbers its
  requests, hook handlers and advice from 2^40 + 1 (broker R64).
- **R7** `LispHost::start` MUST compute, before anything the runtime says is served, the
  set of known package names: the package names of `packages`, of `init_files`, of
  `<root>/lisp/init/main.rkt`, and `remote-control` (since step 1, SEC-0169: for the
  owner's runtime only the init files and the default init; for remote control's eval
  runtime only `remote-control`); and the set of init packages: the
  names of `init_files` and of the default init. A package name the runtime sends that is
  not known MUST be treated as `UNKNOWN_PACKAGE` (`"(unknown)"`) (SEC-0071).

### Runtime startup order

- **R8** The runtime MUST, in this order: parse its arguments (exit 2 on error); install
  the owner guard when `--owner-dir` is given; connect (`--socket`) or adopt
  (`--socket-fd`) the socket, exiting 1 on failure; perform the handshake (R10); install
  the registration sinks; start the GC monitor (R57); install the store guard; then, on a
  command thread (R60), load each init file in order (R17), then each `--package` file in
  order (R18), then send `ready`, then run one major collection; then run the invoke loop
  until the connection closes.
- **R9** With no `--init` the runtime MUST load `init/main.rkt` found as a collection,
  else `<dir of main.rkt>/../init/main.rkt`. Modules of the runtime MUST be required by
  collection path, so that a runtime started through a differently spelled path (a link)
  shares one registry with the init files.

### Handshake

- **R10** The runtime's first frame MUST be `(hello (protocol 20) (runtime S))`, where `S`
  is `racket-cs <version>` on Chez Scheme (`racket-<vm> <version>` otherwise). It MUST then
  read one frame; anything but `(welcome (protocol 20))` MUST end it with a `handshake`
  error and exit 1. End of file before a `welcome` MUST be reported as the core speaking
  another version.
- **R11** The host MUST read `hello` first, within the startup deadline. A protocol outside
  `MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION` (3..=20) MUST be answered with `(welcome
  (protocol 20))`, flushed for at most 200 ms, and fail with `HostError::Handshake` naming
  both versions. Any other first message, a close, or the deadline MUST fail with
  `HostError::Handshake`.
- **R12** For an accepted version `v` the host MUST answer `(welcome (protocol v))` and
  from then on MUST send only what version `v` defines (protocol §5): no `grant` below 5,
  no `setting` below 10, no `load-package` below 12, no `advice-state` below 13, no
  `invoke`/`buffer` in `hook` below 16, and a `disk` transaction source sent as `native`
  below 19.
- **R13** Between `welcome` and `ready` the host MUST serve every request it receives, in
  arrival order, as it would after `ready` (decision E4); a `done` before `ready` MUST be
  logged and ignored. The host MUST NOT send `invoke` before `ready`, except as in R15.
- **R14** On `ready` the host MUST mark itself ready, reset to their defaults the settings
  the previous init files set and these did not (decision 0053), let use-package fetch,
  trust and load what the init files declared (decision 0065), and send the resulting
  `load-package`s. A second `ready` MUST be logged and ignored; a `hello` after the
  handshake MUST be logged and ignored.
- **R15** If, before `ready`, the runtime sends a `read-from-minibuffer` outside any
  invoke (an init file asking the owner, decision 0094), the handshake MUST end
  successfully at once with `is_ready()` false. The host then serves the runtime as after
  `ready` (invokes included) and runs R14 when `ready` arrives later. On the runtime side
  the init file's thread parks (R61), the invoke loop starts, and the remaining init files
  and packages load and `ready` is sent once the answer has come.
- **R16** The whole of R4, R10 to R15 MUST share one deadline, `startup_timeout` from
  `LispHost::start`. `Session::finish` MUST run `after-init-hook` once the handshake has
  ended.

### Loading

- **R17** Each init file MUST be loaded with `dynamic-require` as the package named by its
  package name, with no guard (the owner's rights). A file that raises anything but a break
  MUST NOT stop the runtime: it is reported on stderr as `edom: init file F failed to load:
  MSG`, and in the echo area and `*Messages*` as `init failed: WHERE: MSG`, where `WHERE`
  is `FILE:LINE` of the failure's first source location in the owner's directory or the
  file, else of the last top-level form the control language noted, else the file, with
  paths below the owner's directory made relative to it; what the file did before it
  failed stays.
- **R18** Each `--package` file MUST be loaded under its guard (packages.md). A failure
  MUST be reported on stderr as `edom: package F failed to load: MSG` and otherwise
  ignored.
- **R19** Registrations (`define-command`, `bind-key`, `define-setting`, ...) MUST be sent
  without waiting for their replies; `ready` MUST NOT wait for them either (frames are
  ordered). A refused registration MUST be recorded and said in `*Messages*` with the file
  and line of the form that made it, and in the echo area unless a guarded package made
  it (decision 0126).

### Invokes and budgets

- **R20** `LispHost::invoke` MUST return within `budget` plus the time to serve the one
  message being served when the budget ran out, whatever the runtime sends (decision E2).
  The deadline MUST be checked before each message.
- **R21** An invoke on a dead host MUST return `Failed` with kind `lisp-dead` and message
  `the Lisp runtime is not running (REASON)` without sending anything. A session without a
  host MUST fail a Lisp command with kind `no-lisp`: `CMD needs the Lisp runtime, which is
  not running`.
- **R22** Before sending an invoke the host MUST send the setting changes not yet sent
  (`send_settings`), so the command sees them. Invoke ids MUST start at 1 and increase by
  one for each invoke and each hook run, and are never reused within a connection.
- **R23** The invoke's `deadline-ms` MUST be the budget rounded up to whole milliseconds.
  It is advisory: the runtime MUST NOT stop a command because of it.
- **R24** The invoke's principal MUST be `remote-control` when the editor is serving a
  remote-control client and the command is not remote control's own eval, else the
  principal of the package that defined the command when that package is guarded, else
  the owner (SEC-0091). Requests the invoke makes are made as that principal unless the
  request names a known guarded package of its own (a hook function, a timer, a guarded
  package's code inside another's command), which then wins.
- **R25** If `done` arrives before the deadline the outcome MUST be `Done` or
  `Failed(error)`; `post-command-hook` MUST then run for the command (decision 0121). An
  invoke message too large for a frame MUST give `Failed` with kind `bad-message`.
- **R26** If the deadline passes first, the outcome MUST be `Background(id)`: the host
  returns to its caller, keeps the invoke live and serves its requests as they arrive. The
  session MUST say `CMD is still running in the background` in the echo area.
- **R27** `pump` MUST serve only messages already received, for at most the pump slice
  (default 4 ms, `set_pump_slice`), calling the waker if it stops with messages left; then
  send hooks, process events, grants, settings and package loads, and answer held
  `process-start`s. It MUST return each background or prompting invoke whose `done`
  arrived since the last call, including those whose `done` arrived during a later
  `invoke`, and those failed because the runtime died.
- **R28** When a background invoke ends, the session MUST say `Quit` for kind `quit`,
  `CMD failed in the background: ERROR` for another error, and `CMD finished` on success
  only if the echo area still shows its "still running" notice; and `post-command-hook`
  MUST run for it.
- **R29** Requests MUST be served strictly in arrival order whichever invoke they belong
  to. A `done` for an id the host does not hold live MUST be logged and ignored.
- **R30** When an invoke the host waits for opens a prompt (`read-from-minibuffer` naming
  it, or a nested invoke of it), the wait MUST end at once with `Prompting(id)` and the
  budget left MUST be kept; time waiting for the owner is not the command's (protocol §9).
- **R31** `resume` MUST reply to the prompts the owner answered (or left: kind `quit`)
  and wait again for each prompting invoke whose prompt was answered, for the budget it had
  left, returning its new outcome. A prompting invoke whose `done` arrives otherwise is
  returned by `pump`. The runtime of a prompting invoke dying MUST fail it with
  `lisp-dead` through `pump`.
- **R32** Once an invoke ends, every prompt it opened that is still open MUST be withdrawn
  from the minibuffer, and every nested invoke serving a `run-command` of it that is still
  live MUST be dropped and its request answered with `(error "cancelled" "the command that
  asked for this one is over")`.

### Cancellation

- **R33** `cancel(id)` MUST send `(cancel (id ID))` and return `true` only when `id` is a
  background invoke and the host is alive; else it MUST send nothing and return `false`.
- **R34** `cancel_background` MUST cancel every background invoke and send `cancel` for
  every live hook run, returning how many were asked. `keyboard-quit` (`C-g`) on a key
  MUST call it.
- **R35** On `cancel`, the runtime's reader thread MUST break the command thread if the
  invoke is the one running; the command MUST then drop the edits it had queued and not
  sent, and answer `(done (id ID) (error "cancelled" "the command was cancelled"))`
  (a hook run: `"the hook's functions were cancelled"`). If the invoke has not started it
  MUST never start and MUST be answered `(error "cancelled" "the command was cancelled
  before it started")`. Batches already sent stay applied. A break MUST NOT interrupt the
  runtime between taking an invoke and answering it, nor the writing of a frame.
- **R36** A cancel of a command waiting on a `run-command` of a Lisp command MUST stop the
  innermost running nested command first, each nested invoke answering `done` with
  `cancelled`, outwards until the cancelled invoke itself has answered: one `done` per
  invoke, innermost first.

### Nested commands (`run-command`)

- **R37** A `run-command` naming a live invoke MUST run a native command at once on the
  editor thread and answer it, joining the undo step of the invoke a key started; for a
  Lisp command it MUST send a nested invoke (with `request`, the same `deadline-ms`, the
  same root) and answer the request when that invoke's `done` arrives, after the replies to
  the nested command's own requests. A Lisp command that would be number
  `MAX_COMMAND_DEPTH + 1` (9) in a chain MUST be refused with kind `too-deep`. A
  `run-command` naming an invoke that is not live MUST be refused with `not-running`.
- **R38** The runtime MUST run a nested invoke on the thread of the command waiting for its
  `run-command`, inside that wait. A nested invoke that arrives when nobody waits for its
  request any more MUST be answered `(error "cancelled" "the command that asked for this
  one is over")` and not run.
- **R39** A `run-command` with no invoke MUST be served only before `ready` or while a
  `load-package` is outstanding, only for an init package, and only for a native command,
  run in the current buffer held to no effect class; otherwise it MUST be refused:
  `not-running` (after `ready`, or a Lisp command), `effect-denied` (not an init file),
  `unknown-command` (no such native command).

### Hooks and other notifications

- **R40** The host MUST send `after-change` only after a `subscribe` to it, once per logged
  transaction that names handlers to run now (version 11+), after the key or batch that
  made it. To a version 16+ runtime every `hook` that names handlers MUST carry a fresh
  invoke id and the buffer current for the run (the transaction's buffer, else the editor's
  current buffer, for `after-change`).
- **R41** A hook run MUST be held to `external`, MUST have no budget (nothing waits for
  it; its `deadline-ms` is 50 and advisory), and its requests MUST be made as the package
  each request names. When its `done` carries an error other than `cancelled`, the host
  MUST log `Error running HOOK: ERROR` to `*Messages*`.
- **R42** What the functions of `after-change-functions` change, by an edit or a command
  they run, MUST NOT be reported to them again.
- **R43** The runtime MUST run a hook's handlers in the order the message names them, a
  minor mode's `:after-hook` handlers last, each with the hook's buffer current. Each
  function's queued edits MUST be sent when it returns; a function that fails MUST have its
  queued edits dropped, the runtime MUST send `(message "Error in EVENT (NAME): MSG")`
  (not for kind `quit`), and the other functions MUST still run. The run MUST answer
  `done` once all have run.
- **R44** When the runtime receives a `hook` while a command runs, is queued, or another
  event is queued, the point, point-max and revision sent with it MUST NOT be used (they
  describe the buffer before those ran); likewise for an `invoke` that arrives while
  another runs or is queued.
- **R45** `setting` notifications MUST be applied on the invoke loop, in turn with other
  events; a watcher that raises MUST be reported on stderr and not stop the loop.
  `advice-state` and `grant` MUST be applied by the reader thread as they arrive.
- **R46** A `load-package` MUST load the store package on a command thread, then run its
  `#:config` code, then send `package-loaded` (with `load-failed` and the message on
  failure); a `#:config` failure MUST be reported on stderr and still give a successful
  `package-loaded`.

### Malformed input and death

- **R47** The host MUST treat as fatal: end of file, a frame over 16 MiB, a payload that is
  not UTF-8 or not one datum of the subset, a datum that is not a message, a malformed
  request or `done` with no readable `id`, and any write error. Fatal means: the socket is
  closed, the child killed (R5), `is_alive()` becomes false, `death_reason()` holds the
  reason, every background and prompting invoke completes through `pump` with
  `lisp-dead`, and later invokes fail with `lisp-dead` (R21).
- **R48** The host MUST answer a malformed request with a readable `id` with `bad-message`;
  MUST end the invoke of a malformed `done` with a readable id as failed with
  `bad-message`; and MUST log and ignore unknown tags and malformed notifications.
- **R49** The runtime MUST end the session (exit 1, `edom runtime: connection lost:
  REASON` on stderr) on a frame it cannot read; MUST answer a malformed `invoke` with a
  readable id with `done (error "bad-message" ...)` in its turn; MUST fail the request a
  malformed `reply` with a readable id answers with `bad-message`; MUST log and ignore
  unknown tags, replies to unknown requests and a second `welcome`. When the connection
  closes it MUST wake every request waiting for a reply with the error kind
  `connection-closed` and return from the invoke loop; exit status 0 when the core closed
  it cleanly.

### Restart and reload

- **R50** The host MUST NOT restart a runtime by itself (decision E8). A dead runtime
  leaves the session running with its buffers, undo history and native commands.
- **R51** `Session::restart_lisp(&config)` MUST kill the old runtime's processes, drop the
  old host (killing its child) before spawning the new one, abandon the old background
  invokes, fail the remote-control requests whose commands ran in the old runtime with
  `lisp-dead` ("the Lisp runtime was restarted"), and spawn and hand-shake a new runtime
  with `config`. On error the session MUST be left without a runtime. See R67 for what it
  forgets.
- **R52** `reload-init` (`Session::reload_init`) MUST find and check the init files again
  through the session's `Reconfigure`, kill the old runtime's processes, drop the old host,
  forget everything the old runtime defined and bound (the keymaps go back to edom's own),
  and start a fresh runtime. On success it MUST say `Init files loaded again in N ms`; on
  error it MUST reset the settings the old init files set, say why
  (`reload-init: ERROR; running without Lisp`), and leave the session without Lisp. A
  session with no `Reconfigure` MUST say `reload-init: this session has no init files to
  load`.
- **R53** When the shell cannot start the runtime (no root found, spawn or handshake
  error), it MUST run without Lisp and say `Running without Lisp (no init, no Lisp
  commands): ERROR`.

### Flow control

- **R54** The host's reader thread MUST queue at most 256 decoded messages; a full queue
  blocks it, and so the runtime's writes. When more than 1 MiB of frames waits to be
  written, the host MUST stop serving requests (`invoke` waits, bounded by its deadline;
  `pump` returns) until the writer drains below it. Nothing is dropped.
- **R55** A reply too large for a frame MUST be replaced by a reply with kind `too-large`
  (`the reply (N bytes) exceeds the maximum frame size`). Process output MUST be sent in
  pieces of at most 1 MiB cut between characters.
- **R56** A key that runs a native command, with no Lisp hook to run, MUST send the
  runtime no message (decision 0118).
- **R57** The runtime MUST send one `(gc-pause (us N) (major B))` per garbage collection,
  `N` the collection's wall-clock duration in microseconds (rounded, at least 0) and `B`
  whether it was major. The host MUST keep at most 65536 unread pauses, dropping the oldest.
- **R58** Waits that keep a deadline (`recv_deadline`, `wait_uncongested`) MUST poll with
  `yield_now` once the deadline is within 8 ms, and before that block for 1/64 of the time
  left and look again (decision E9).

### Threads and principals in the runtime

- **R59** Only the reader thread reads the socket. Every frame MUST be written while
  holding the client's lock, so frames never interleave; request ids MUST start at 1 and
  go out in increasing order.
- **R60** The invoke loop MUST take events one at a time in arrival order. Each command a
  key or `M-x` started, each hook run, each process callback, each package load and the
  init files MUST run on a command thread of its own while the invoke loop waits for it to
  end or park; so at most one of them runs at a time, apart from parked ones.
- **R61** A `read-from-minibuffer` MUST first flush the code's queued edits, then park the
  thread: the invoke loop goes on with later events, and the reply is an event that gives
  the thread its turn back, after which what was known of the buffer is asked again. Code
  not on a command thread (a setting's watcher on the invoke loop) MUST fail with
  `not-running`. A prompt from code outside any invoke MUST name its package.
- **R62** Code MUST run as the package that defined it: a command's body as the package
  that registered the command last, a hook function as the file that added it, a process
  callback as the package that started the process, a store package and its `#:config` as
  its declared name. Init files' code runs with no guard.
- **R63** Code of a guarded package MUST run on a Racket thread of its own made under the
  package's security guard, a weaker code inspector, a fresh plumber and an environment
  holding only `HOME USER LOGNAME PATH TZ TZDIR LANG LC_ALL LC_CTYPE LC_MESSAGES LC_COLLATE
  LC_NUMERIC LC_TIME TERM TMPDIR SHELL`; the caller waits for it. A break of the caller MUST
  be passed to that thread, and a break that ends it raised again in the caller. What it
  raises MUST be rebuilt on its thread into an exception the runtime made; a thread that
  ends without a result MUST raise `NAME: the package's code ended without returning: ...`
  (SEC-0081). Code already running as that package under its guard MUST call straight on.
- **R64** A command that raises MUST answer `done (error KIND MSG)`, `KIND` the
  `exn:fail:edom` kind if it raised one (a core error reply's kind included), else
  `lisp-error`; its queued edits MUST be dropped. A command that names neither a command
  the runtime defines nor advice MUST answer `unknown-command` (`no command named "C" is
  defined in the Lisp runtime`). On success the queued edits MUST be flushed before `done
  (ok)`, and a refused flush fails the invoke with the core's error.
- **R65** `remote-control`'s eval MUST run confined (no commands, keys, hooks, settings,
  modes or packages), on a thread under a custodian with a 256 MiB memory limit, in a
  namespace of its own that lives as long as the runtime (decision 0070).
- **R66** A hook run (protocol 16) cancelled while it is still queued MUST never run: none
  of its functions is called, and it MUST be answered `(done (id ID) (error "cancelled"
  "the hook's functions were cancelled before they ran"))` in its turn.
- **R67** `restart_lisp` MUST, before it spawns the new runtime, forget everything the old
  runtime defined and bound as `reload-init` does (R52: its commands go, the keymaps go back
  to edom's own); on a spawn error it MUST also reset the settings the old init files set
  (decision E11).

### Bounds (2026-11-21)

- **R68** Every frame, either way, MUST carry a payload of at most 16,777,216 bytes (16 MiB,
  `MAX_FRAME_LEN`, `max-frame-length`) holding one datum nested at most 128 levels deep (a
  top-level datum is level 0; `MAX_DEPTH`, `max-nesting-depth`); integers MUST lie in
  `[-2^63, 2^63-1]`. A frame the runtime would send past these MUST NOT be written: building
  it raises a wire error (`frame of N bytes exceeds 16777216`) in the code that asked, before
  any state changes, and nothing of it reaches the socket. Received past them: R47, R49.
- **R69** The runtime MUST answer every invoke and every hook run with exactly one `done`,
  whatever its error is. An error message MUST be cut to at most 65,536 characters followed by
  `...` before it is sent, so that a `done` always fits a frame; a `done` that still cannot be
  written for any reason other than a closed connection MUST be replaced by `(done (id ID)
  (error "lisp-error" "the command's error could not be sent"))`. (Divergence D6.)
- **R70** A command's queued edits MUST be flushed early, as one more batch of the same
  invoke, once 2,048 operations or 1,048,576 characters (`max-queued-ops`,
  `max-queued-chars`) are queued, so that no `ops` frame comes near R68's limit; a single
  `insert` whose text alone exceeds R68 fails the command (R64) with nothing of it applied.
- **R71** A value that crosses out of a guarded principal's code by being raised MUST be
  rebuilt as R63 says, the copy walking at most 100,000 parts (`plain-value`; parts past the
  budget become the string `"..."`); a value that is not an exception is described by its `~e`
  form cut to 1,000 characters (`error-print-width`), or `a value that does not print` when
  printing it raises.
- **R72** Remote control's `eval` (R65) MUST return its value and its output each cut to
  262,144 characters followed by `...`; past the 256 MiB limit its custodian is shut down and
  the eval MUST fail with `eval-error` naming the line, the runtime going on. Nothing else
  bounds its time but `C-g` (R34) or the runtime's death.
- **R73** The runtime's own state that grows with input MUST be bounded as follows: pending
  requests by the requests outstanding (each removed when its reply arrives or the connection
  closes); the invokes cancelled before they started by R35's rule that an id at or below the
  one being started is dropped; parked turns by the prompts open (the core allows one per
  minibuffer). The event queue and the hook handlers are bounded only by what the core sends
  and subscribes; the host's flow control (R54) is the bound.

### Errors and ordering (2026-11-21)

- **R74** A hook message naming a handler id the runtime does not hold (removed since, or of
  an older runtime) MUST skip that id silently and run the others in their order; an empty
  list of handlers MUST still answer `done` (ok) for a hook run.
- **R75** A cancel MUST reach only the code a break can stop: the command or hook run whose
  invoke is running on a command thread (R35, R36). A cancel naming an invoke that is parked
  at a prompt (R61) MUST NOT break it and MUST NOT withdraw its prompt; it is recorded as
  R35's "not started" entry and has no effect, and the parked code ends when its prompt is
  answered or left (`quit`). A process callback, a setting watcher (R45), a package's load
  (R46) and an init file have no invoke id and MUST NOT be cancellable; one that does not end
  holds the invoke loop until the runtime dies or is restarted (Divergence D5).
- **R76** A break MUST NOT be caught by Lisp code: the control Lisp's `condition-case` (any
  head, `t` included), `ignore-errors` and elisp-lite's `condition-case` match only
  non-break values; `unwind-protect` (both) MUST run its unwind forms on a break and then let
  the break go on (control-language.md R37, R71; elisp-lite.md R12).
- **R77** Dynamic state MUST follow the code across the guarded thread boundary (R63) as
  follows: Racket parameters are the caller's parameterization with the guard, inspector,
  plumber, environment, custodian and `current-package` replaced; elisp-lite's special
  variables are shallow, on the one cell, so a binding made on either side is seen by the
  other and undone on every unwinding exit, on whichever thread it was made (elisp-lite.md
  R96, decision C-24); a thread killed outright does not unwind and its caller gets R63's
  "ended without returning" error.
- **R78** Match data MUST be per principal in the control Lisp (control-library.md R107,
  keyed by `current-package`) and one for all principals in elisp-lite (elisp-lite.md R103);
  nothing in the runtime MUST carry one into the other.
- **R79** Runtime lifecycle. The host's states are `Starting` (from `start`), `Handshaking`,
  `Loading` (after `welcome`, before `ready`; or `Asking` per R15), `Ready`, `Dead` (R47, a
  startup error, or `drop`). Transitions: `Starting -> Handshaking` on `accept`;
  `Handshaking -> Loading` on an accepted `hello`; `Loading -> Ready` on `ready`;
  `Loading -> Ready` with `is_ready()` false on R15's prompt, then `is_ready()` true on
  `ready`; any state `-> Dead` on R4's errors, R47's fatal input or `drop`. `Dead` is final:
  no transition leaves it (R50); `restart_lisp` and `reload-init` make a new host (R51, R52).
  No invoke MUST be sent in `Starting`, `Handshaking` or `Loading` (R13) and none in `Dead`
  (R21).
- **R80** `restart_lisp` and `reload-init` MUST, before the new runtime's first message is
  served: answer every remote-control request whose command ran in the old runtime with
  `lisp-dead`; withdraw every prompt the old runtime opened (`forget_lisp_reads`); and forget the old runtime's
  hook subscriptions, timers' handlers and processes (R51, R52, R67). A timer whose handler is
  gone MUST be dropped when due (SEC-0094).
- **R81** A Lisp command defined with the name of a native command MUST shadow it for keys,
  `M-x` and `run-command` while the runtime that defined it lives; forgetting that runtime's
  definitions (R52, R67) MUST put the native command back. A use-package stub (packages.md
  R37) is not a native command to put back: the Lisp command that replaces it MUST NOT keep
  the stub (regression: commit af0b6561, "a use-package stub is not kept as a shadowed
  native"; `upcase-word` became native and the example `upcase-word-at-point`, commit
  e7d4b36f).

### What guarded code cannot do (2026-11-21)

Each rule names the attacker of `docs/threat-model.md` it holds against and its mechanism.
"Guard only" marks a property held by nothing but the runtime's in-process guard (Racket's
security guard, code inspector and module protection, `call-as-package`): a bug in Racket or in
the runtime there is a way out (threat model, Known limits).

- **R82** (guarded package, fetched Elisp, remote `eval`) Guarded code MUST NOT run with the
  owner's rights: a function, macro expansion, hook function, timer function, setting
  watcher, process callback, advice name, printer (`prop:custom-write`, `prop:object-name`, a
  chaperone) or abort handler of a guarded principal MUST run on that principal's thread
  under its guard (R63, SEC-0081, SEC-0090, SEC-0105). Guard only.
- **R83** (same) Guarded code MUST NOT use a protected export of `runtime/`, `elisp-lite/` or
  `init/` (the client, the socket, Elisp cells, the evaluator, the sinks), however it names
  the module (a path, `dynamic-require`, a resolver of its own) (SEC-0082). Guard only
  (module protection).
- **R84** (same) Guarded code MUST NOT open a socket, a file, a program or a link but as R18's
  guard allows: `unix-socket-connect` and `-listen` ask the guard first (SEC-0082); links are
  followed before the comparison (SEC-0089); `execute` and links are always refused. Guard
  only. Programs it asks the core for are held at the core's choke point (SEC-0091, SEC-0110),
  which is not the guard.
- **R85** (same) Guarded code MUST NOT load `racket/gui`, `mred`, `framework`, `mrlib`,
  `drracket`, `sgl`, `embedded-gui` or `gui-debugger` (`guarded-denied-libraries`,
  package.rkt:685), refused with `load: package P may not load PATH: the GUI libraries reach the
  clipboard and the screen without asking its guard` (SEC-0092). Guard only, and a deny-list:
  another installation library that reaches the system through the FFI without asking the
  guard is not refused, and one the owner loaded first is declared already.
- **R86** (same) Guarded code MUST see only R63's environment variables, through Racket's
  `getenv` and `environment-variables-names`, the control Lisp's `getenv` and Elisp's
  (SEC-0092); a program it has the core start runs in the owner's environment with at most
  `LANG`, `LC_*`, `TERM`, `TZ`, `COLUMNS`, `LINES`, `NO_COLOR` changed (SEC-0110, the core).
- **R87** (same) A flush callback guarded code adds MUST never run: its plumber is its own and
  nothing flushes it (SEC-0090). Guard only.
- **R88** (same) Guarded code MUST NOT end or stop the runtime: `exit` MUST raise in it (as
  remote `eval`'s `exit-handler` does), and it MUST NOT reach the runtime's root custodian
  (`current-custodian` is a custodian of its own, so `custodian-shutdown-all` ends only its
  own threads). (Divergence D7: only remote `eval` holds this today.)
- **R89** (remote `eval`) Remote control's `eval` MUST be confined (R65): no command, key,
  hook, setting, mode, advice, package, timer or function definition; `exit` raises `remote
  control's code may not end the runtime`; `#lang` other than the control Lisp and `require`
  of modules are refused (`refusing-resolver`); queries and evaluations are refused while
  `remote-control-reads` is off (SEC-0104, the core).
- **R90** (any guarded principal) A request a guarded principal makes MUST be checked by the
  core for that principal (R24, SEC-0091): a package name the host did not compute (R7) is
  `(unknown)`, guarded and granted nothing; a guarded package's command declared `external`
  still runs only the native commands its principal may.

### Bounds on the editor thread

- **R91** Nothing the runtime sends MUST hold the editor thread longer than R20 (an invoke's
  budget plus one message), R27 (the pump slice, 4 ms) or, for one message, the time to serve
  it: a query of the core is bounded by its own part (searches 100 ms, control-library.md
  R30; regexps 64 KiB, R17).

### The owner's cache of compiled files

- **R92** With `--owner-cache DIR` a compiled form MUST be read only under the key
  SHA-256(runtime key, every checked owner file's path and digest sorted by path, the file's
  path, its digest) and only after the file's bytes hashed to its checked digest; an entry
  that cannot be read or is not a compiled module MUST be ignored and the file compiled from
  source; a failed write MUST only cost the next start a compile; entries no checked file
  has as its key MUST be removed after each write. The cache directory MUST be used only
  when the host's checks of the owner's directory pass for it too (decision 0052); else
  nothing is cached. A `.zo`'s own bytes are not hashed: whatever can write that directory
  runs code as the owner (a process of the user's, out of scope).

### The guard's seam, and what the first pass missed (2026-11-21, second pass)

- **R93** The Racket guard of guarded code is specified once. What the guard checks (files,
  network, links, the thread `call-as-package` makes, what crosses back, protected exports,
  the GUI deny-list, confinement, store digests, real paths, the per-package custodian) is
  [security/broker.md](../security/broker.md) R23 to R32 and R40 to R43; *when* each guard is
  in force is this file's R62 and R63; *what guarded code cannot do* as a consequence, against
  each attacker, is this file's R82 to R90 and R94 to R97; what holds guarded Elisp inside the
  one obarray on top of that is [elisp-lite.md](elisp-lite.md) R80 to R93 and R105 to R112;
  how a package comes to be guarded (fetch, trust, digests, lazy load) is
  [packages.md](../packages-system/packages.md). Other specifications MUST cite these rules
  rather than restate them; where a restatement here (R63, R77) and broker.md differ on the
  mechanism, broker.md governs and the difference is a divergence of this file.
- **R94** (guarded Racket package) Guarded code MUST NOT run code outside its guard by
  starting another Racket context the guard does not follow: a place (`dynamic-place`,
  `place`, `racket/place`'s distributed forms) starts with the default security guard, code
  inspector, load handler and environment, so it MUST be refused to guarded code (as R85's
  libraries are) before any place is created. The same holds for any other primitive that
  makes a context with fresh parameters (a new namespace with a fresh module registry is
  harmless; a new place or OS process is not). Guard only. (Divergence D9.)
- **R95** (guarded Racket package) Guarded code MUST NOT declare a module that code of another
  principal will instantiate: a declaration it makes (`eval` of a `module` form, with or
  without `current-module-declare-name`, `namespace-anchor->empty-namespace` of its own anchor,
  `module->namespace` of its own module) MUST land either in a module registry no other
  principal requires from, or under a resolved name inside the package's own directory. A
  module the owner's code, the runtime or another package requires MUST be declared from its
  file through the load handlers (`install-store-guard!`, the owner guard, R92), never found
  already declared by guarded code: otherwise its body runs as whoever requires it first (the
  owner for `elisp-lite/package`, `elisp-lite/data` or a library the owner's `eval-region`
  requires; another store package, whose digest check is then never made). Guard only.
  (Divergence D10.)
- **R96** (any guarded principal) The parameters a guarded call starts from MUST NOT carry the
  caller's rights or the caller's mutable state into the callee. In addition to what R63 and
  broker.md R26 replace: `current-blanket-access` MUST be the callee's own (empty for every
  principal but the confined one running its own `eval`), and `current-namespace` MUST NOT be
  a namespace the owner's code evaluates in (`eval-region`'s, `lisp/init/eval.rkt`); a
  guarded callee that gets the owner's namespace can redefine the owner's top-level
  definitions there (`namespace-set-variable-value!`) with closures of its own, which the
  owner's next evaluation then calls as the owner. R77's "the caller's parameterization" is
  read with these exceptions. Guard only. (Divergence D11.)
- **R97** (guarded package) A package whose custodian has been shut down (by its own
  `custodian-shutdown-all`, R88, or by broker.md R43's limit) MUST stay stopped until the
  runtime is restarted: every later call as the package MUST fail with kind
  `package-stopped` and the message `P was stopped; restart Lisp (restart-lisp) to run it
  again`, and no call MUST raise Racket's own `thread: the custodian has been shut down`.
  (Divergence D12.)
- **R98** The events the runtime holds unstarted MUST be bounded by a number that does not
  grow with time: for each repeating timer at most one run is queued or running (the core
  MUST NOT queue a timer's run while an earlier run of the same timer is unanswered; Emacs's
  timers never overlap), and the process output queued for one process's callback MUST be
  at most 4 MiB (the core holds or reads no more of that process's output until the callback
  has taken it). Putting an event in the queue and taking one out MUST each cost time
  independent of the queue's length. R73's last sentence is read with this rule: the
  runtime's reader thread reads every frame as it comes, so the host's flow control (R54)
  never sees a slow callback. (Divergence D13.)

### Hardening, third pass (2026-11-22)

Descriptors, upgrades under a running runtime, and file names as macOS keeps them.

- **R99** The runtime's open descriptors MUST be bounded per principal, and the owner's
  MUST keep a reserve. A GUI application on macOS starts with a soft limit of 256 open
  files, and the runtime inherits it; at start the runtime (or the host, before it spawns
  it) MUST raise the soft limit to at least 4,096 (or the hard limit, if lower). A guarded
  package MUST hold at most 256 open ports, listeners and descriptors of its own at once
  (its custodian's), one more failing in the package's code with `P has 256 files open`;
  so no package's leaked ports make the owner's next `require`, `insert-file-contents` or
  the runtime's own lazy loads (R100) fail with `Too many open files`. (Divergence D14.)
- **R100** Every module the runtime runs MUST come from the Lisp it started from. Code it
  requires late (the Elisp loader, `elisp-lite/data`, `racket/os`, R95's list) MUST either
  be instantiated at start or be checked to be the start's (the bundle's digest of
  `Resources/lisp`): replacing the application while it runs (an update copied over it)
  MUST NOT make a running runtime load the new release's modules beside the old's. A
  `restart-lisp` after such a change starts the new release's runtime, whose handshake
  (R10, R11) decides. (Divergence D15.)
- **R101** When the Racket that runs the runtime is not the one its compiled files were
  made by (the bundle's `compiled/` files and the `racket` the host finds, R1), startup
  MUST fail with `HostError::Handshake` (or `Exited`) saying both versions
  (`the compiled Lisp is for Racket A; racket here is B: rebuild edom`), not Racket's read
  error alone; and the host MUST NOT compile into the bundle (it is read-only) or silently
  compile every module in memory at each start (R92's cache is for the owner's files only).
  (Divergence D16.)
- **R102** The owner's checked files (R1's `--owner-file`, R92) MUST be compared by path
  after Unicode normalization (NFC) on both sides: APFS finds a file by either form of a
  name, and the form a `require` string is written in need not be the one the directory
  listing gave the host. A file checked under one form and required under the other MUST
  be loaded as checked, not refused as `not checked before the runtime started`.
  (Divergence D17.)

### The language of guarded code outside the sandbox (2026-11-22)

- **R103** (guarded Racket package; SEC-0148) A runtime that the operating system does not
  confine MUST load a guarded module (a `--package` file, a store package's module, and each
  module of a guarded package's own directory that either `require`s) only when its text
  starts, after white space and `;` comments, with `#lang control`, `#lang elisp-lite`,
  `#!control` or `#!elisp-lite`; any other module (another `#lang`, `#reader`, a bare
  `module` form) MUST be refused before any of it runs, with the error "load-package: P may
  not load PATH, which is #lang L: outside the sandbox a guarded package is written in
  #lang control or #lang elisp-lite, ...". The module MUST be declared from the bytes
  whose language was checked, never from a compiled file in the package's directory. The
  sandboxed runtime (`--sandboxed`, [security/broker.md](../security/broker.md) R62) allows
  every language: there the operating system holds what R94 cannot. This is what keeps D9
  from reaching the owner's runtime.

### Fourth pass: two runtimes, one editor thread (2026-11-22)

- **R104** *What waits for a runtime is bounded, notifications included.* R54 stops serving
  requests while more than 1 MiB of frames waits to be written, but hooks' runs, timers'
  runs, after-change summaries, settings, grants and process output are queued for the
  writer whatever the outbox holds. The host MUST bound the whole outbox: past a limit
  (64 MiB) it MUST end the connection as a protocol error ("the runtime stopped reading:
  N bytes wait for it"), which for the sandbox is R65 of
  [broker](../security/broker.md#R65) and for the owner's runtime R50's death. Otherwise a
  runtime that stops reading (a sandbox whose guard a package escaped, a runtime stopped
  by a debugger or swapped out) while it subscribes to every transaction grows the
  editor's memory with every key the owner types, until the app is killed with its unsaved
  buffers. (D18.)
- **R105** *One pump slice for both runtimes.* R27's slice (4 ms) MUST bound the time
  `Session::pump` spends serving both runtimes' messages together, and the sandbox's share
  MUST NOT exceed half of it while the owner's runtime has messages waiting, so that a
  guarded package flooding requests neither doubles the Lisp's hold on each frame nor
  delays the owner's own commands' requests behind its own. (D19.) Since step 2 of the
  permission model (SEC-0170) every sandboxed runtime (the shared one, remote control's
  eval runtime, each package with powers' own) serves within what is left of the same
  slice, each at most half of it: more runtimes never lengthen the Lisp's hold on a frame.

### Step 1 of the permission model (2026-11-25, SEC-0169)

- **R106** *The owner's runtime loads no `--package` file.* A runtime started without
  `--sandboxed` MUST NOT load a `--package` file: each is said on stderr (`edom: package F
  is not loaded: guarded packages run only in the sandbox, never in the owner's runtime`)
  and skipped, and `ready` is sent as usual. The host never passes one to it
  ([security/principals.md](../security/principals.md#R70)): `LispHost::start` with
  `packages` and no sandbox fails, and a session with `--package` files and no sandbox
  loads none and says so. This replaces R18 for the owner's runtime; R103 then applies only
  to a runtime started alone over a sandbox (the spike's use).
- **R107** *Remote control's eval runtime.* With `--sandboxed --remote-eval` the runtime
  MUST load no init file and no package, send `ready`, and then load only edom's
  `init/remote-control` module, which defines `remote-control-eval`
  ([security/principals.md](../security/principals.md#R71)); `--remote-eval` without
  `--sandboxed` is a usage error (exit 2). Its ids are numbered from `--id-base`
  2199023255552 (2^41).
- **R108** *Owner libraries.* In the owner's runtime (request id base 0),
  `current-library-approver` MUST ask the core with protocol 23's `library-approval` and
  return `(NAME ((FILE SHA) ...))`, or raise the core's refusal; `elisp-package` loads an
  approved library under NAME unguarded, inside `call-with-owner-library`, which checks
  every Elisp file read meanwhile against the digests from the bytes it evaluates. A
  `load-package` the owner's runtime is sent (only an approved package, R115 of
  [packages](../packages-system/packages.md)) is loaded unguarded as NAME. In a sandboxed
  runtime the approver is `#f`.

## 5. State and persistence

In memory, host: the live invokes (id, command, declared effect, buffer, root, parent,
depth, `deadline-ms`, the request it serves, the hook it runs, principal), the background
and prompting sets, the completed list for `pump`, open prompts by request id, held
`process-start`s, the runtime's processes, the known and init package names, the protocol
version from `hello`, counters (`requests_served`, `messages_sent`), and up to 65536 GC
pauses. Runtime: pending requests by id, the event queue, the hook handlers by id, the
parked turns, the set of invokes cancelled before they started, the registry
(commands, bindings, variables and functions for describe-\*), the guarded packages and
their grants.

On disk: the socket file and its directory exist only from spawn until the connection is
accepted (R2). The runtime writes compiled forms of the owner's files into `--owner-cache`
(format and keys in [../packages-system/packages.md](../packages-system/packages.md) and
decision 0052); a failed write only means the next start compiles again. Nothing else is
written by the runtime as such. Nothing survives a restart: a new runtime starts from its
init files.

## 6. Errors

| Error | When | Text |
|---|---|---|
| `HostError::Spawn(io)` | socket, listener, pipe, threads or the child cannot be made; executable missing | `could not start the Lisp runtime: E` |
| `HostError::Exited(status)` | the child exited before connecting | `the Lisp runtime exited during startup (S)` |
| `HostError::Handshake(why)` | no connection, no/ wrong `hello`, version mismatch, close or timeout before `ready` | `Lisp handshake failed: WHY`; e.g. `the runtime speaks protocol P, this host speaks 20`, `timed out waiting for ready`, `REASON (while waiting for hello)` |
| `lisp-dead` | an invoke on, or outstanding at the death of, a dead runtime | `the Lisp runtime is not running (REASON)`; REASON e.g. `the Lisp runtime closed the connection`, `bad frame from the Lisp runtime: ...`, `write to the Lisp runtime failed: ...` |
| `no-lisp` | a Lisp command in a session without a runtime | `CMD needs the Lisp runtime, which is not running` |
| `too-deep` | R37 | `CMD would be Lisp command number N in a chain of run-command; the limit is 8` |
| `not-running` | R37, R39, R61 | as in `host.rs` and `client.rkt` |
| `cancelled` | R32, R35, R38, R66 | as quoted in those rules |
| `bad-message` | R25, R48, R49 | the decoder's reason |
| `too-large` | R55 | `the reply (N bytes) exceeds the maximum frame size` |
| `handshake` (runtime, exit 1) | R10 | `the core speaks protocol P, this runtime speaks 20`; `the core closed the connection without a welcome (it speaks another protocol version than 20?)`; `expected welcome, got ...` |
| `connection-closed` (runtime) | a request after or across the close | `the connection to the core is closed` |
| init file failure | R17 | `init failed: FILE:LINE: MSG` in the echo area and `*Messages*` |
| `CMD failed in the background: E` | R28 | echo area |

Core error kinds that requests can be answered with are listed in protocol §11.

## 7. Security

- The runtime is a separate process; the editor thread never touches its socket (decision
  E1). Its stdin is `/dev/null` (or the socket pair, sandboxed); `-U` and removing `PLT*`
  variables keep user and environment collections from shadowing edom's modules
  (SEC-0085).
- The socket directory is private (0700) and gone before any Lisp code of the owner's
  runs (R2). Exactly one connection is accepted.
- The host never takes the runtime's word for a principal: package names are checked
  against the set computed before the handshake (R7); anything else is `(unknown)`, which
  is guarded and asked about by nobody. A command's package is the loader's, not the
  command's claim (P-22).
- Principals: the owner (init files), each guarded package (`--package`, store packages,
  Elisp packages loaded by elisp-lite), and the confined `remote-control`. What each may
  reach is the guard's (packages.md); R62 and R63 say when each guard is in force. Hook
  runs are held to `external` (R41) but every request is made as the package that makes
  it.
- Untrusted input reaching the host: every frame from the runtime, bounded to 16 MiB, 128
  levels of nesting, 256 queued messages and 1 MiB of unwritten replies (R54); invoke
  depth is bounded to 8 Lisp commands (R37); an invoke's hold on the editor thread is
  bounded by its budget (R20). A runtime that floods requests or stops reading cannot
  block the editor thread.
- Owner's files are loaded only if their bytes still hash to the digest the host checked,
  and from source (packages.md, decision 0035).
- Sandboxed runtime (SEC-0108, SEC-0150): the guarded packages the host loads run in a
  second runtime with no network (Unix sockets included), no programs, reading only the
  installation, `<root>/lisp` and the store, writing only its data and temporary
  directories; what the owner grants them of files the core makes for them (broker R62 to
  R67). The owner's runtime is never confined, and is never asked to run what the sandbox
  should (R49).
- Known gap: the kill reaches only the direct child, not programs it started outside the
  core's process API, and nothing runs if the host process itself is killed (decision E5).
- Attackers that reach the runtime (threat model): a guarded package (`--package`, a store
  package, `elisp-package`), a fetched Elisp library, remote control's `eval`, and the code
  of a repository named as a use-package source (only once the owner trusted its exact
  content, packages.md R56). What each cannot do is R82 to R90 and R94 to R97 (the guard's
  mechanism: R93, security/broker.md R23 to R32, R40 to R43); R82 to R85, R87 and R94 to R96
  rest on the in-process guard alone, and the second pass found two ways around it for a
  guarded Racket package (D9, D10). What none of them is kept from: using the runtime's CPU and
  memory without bound (only remote `eval` has a memory limit, R72), holding the invoke loop
  from a callback or watcher no cancel reaches (R75, D5), and, from a Racket-language
  package, ending the runtime (R88, D7). Each of these costs the owner his Lisp until a
  restart, not his files: the runtime's death leaves the session, its buffers and undo
  running (R50).

## 8. Performance

- The editor thread MUST NOT block on I/O to the runtime (R54); an invoke holds it for at
  most its budget (4 ms default) plus one message (R20); `pump` for at most its slice
  (4 ms) (R27). Measured by `lisp-host/tests/fake_peer.rs::a_slow_command_returns_at_the_budget_not_when_a_late_timer_fires`,
  `a_flood_of_queries_cannot_hold_invoke_past_its_deadline`,
  `a_peer_that_never_reads_replies_cannot_block_the_host`, and the bench gate (`just
  bench`, `bench/src/scenarios.rs` `lisp_command`, `lisp_in_loop_typing`,
  `fake_peer_scenario`), target keystroke-to-pixel p99 under 8 ms
  ([docs/performance.md](../../performance.md)).
- A native key sends nothing to the runtime (R56):
  `tests/integration/tests/lisp_command_latency.rs::native_keys_send_the_runtime_nothing`.
- Startup: the runtime loads its init files in its own process (about 190 to 200 ms warm,
  docs/performance.md), overlapped with the renderer's setup through `start`/`finish`
  (EN-0010); a major collection runs once after the init files load (decision 0118) so no
  older-generation collection of init data lands in a later command. No test bounds
  these.
- Round trips per command are counted by `requests_served`/`messages_sent` and
  `client-round-trips`: `tests/integration/tests/lisp_round_trips.rs::workloads_are_correct`.

## 9. Conformance

Rust paths are `file::test_name`; Racket ones `file::"test-case"`.

| Rule | Test |
|---|---|
| R1 | `lisp-host/tests/spawn.rs::spawn_runs_the_runtime_with_the_documented_command_line_and_reaps_it_on_drop`; `lisp-host/src/child.rs::the_runtime_sees_only_edoms_and_the_installations_collections` |
| R2 | `lisp-host/src/child.rs::socket_dirs_are_fresh_private_and_removed` |
| R3 | unchecked |
| R4 | `lisp-host/tests/spawn.rs::a_runtime_that_exits_at_once_fails_fast`, `::a_runtime_that_never_connects_times_out_and_is_killed`, `::a_missing_executable_is_a_spawn_error` |
| R5 | `lisp-host/tests/spawn.rs::spawn_runs_the_runtime_with_the_documented_command_line_and_reaps_it_on_drop`, `::a_runtime_started_and_dropped_before_it_is_finished_is_killed`, `::a_killed_runtime_is_noticed_reaped_and_can_be_restarted` |
| R6 | `lisp-host/src/sandbox.rs::the_profile_names_parameters_and_no_paths`; `tests/integration/tests/sandbox.rs::a_sandboxed_runtime_starts_and_runs_a_guarded_packages_command`, `::the_sandbox_refuses_unix_sockets_even_in_its_own_directory` |
| R7 | `tests/integration/tests/processes.rs::describe_key_names_the_package_that_defined_a_command` (partly; the `(unknown)` fallback is unchecked) |
| R8 | `lisp/runtime/tests/main-test.rkt::"the runtime loads init files, serves invokes and exits 0 when the socket closes"` (order of steps partly) |
| R9 | `lisp/runtime/tests/main-test.rkt::"with no --init the default init module is loaded"`, `::"started through a symbolic link, the runtime still shares one registry with init files"` |
| R10 | `lisp/runtime/tests/client-test.rkt::"hello is sent first and welcome is awaited"`, `::"a version mismatch fails the handshake"`, `::"anything but a matching welcome fails the handshake"`; `lisp/runtime/tests/main-test.rkt::"a refused handshake exits 1"`; `lisp/runtime/tests/wire-test.rkt::"the protocol version is 20"` |
| R11 | `lisp-host/tests/fake_peer.rs::wrong_protocol_version_is_answered_with_this_sides_version_and_a_close`, `::a_first_message_other_than_hello_fails_the_handshake`, `::peer_closing_during_the_handshake_is_an_error`, `::handshake_times_out_when_the_peer_is_silent`; `lisp-host/tests/spawn.rs::a_runtime_with_the_wrong_protocol_version_is_rejected_and_killed` |
| R12 | `lisp-host/tests/protocol3.rs::malformed_version_3_requests_are_answered_with_bad_message` (version 3 served); the per-version gating of each notification is unchecked |
| R13 | `lisp-host/tests/fake_peer.rs::handshake_registers_commands_and_bindings`; ignoring `done` before `ready` unchecked |
| R14 | the distribution's setopt_in_the_init_file_sets_settings_that_reload_init_takes_back; second `ready`/`hello` ignored unchecked |
| R15 | `tests/integration/tests/lisp_readers.rs::an_init_file_that_asks_ends_the_handshake_and_loads_the_rest_after_the_answer`, `::c_g_at_an_init_files_prompt_stops_that_file_and_the_rest_load`; `lisp/runtime/tests/minibuffer-test.rkt::"code run with client-run-waiting! (the init files) asks and goes on after the answer"` |
| R16 | `lisp-host/tests/fake_peer.rs::handshake_times_out_when_ready_never_comes`; `lisp-host/tests/spawn.rs::a_runtime_that_connects_and_says_nothing_times_out_and_is_killed`, `::a_runtime_started_early_and_finished_later_serves_as_one_spawned_at_once` |
| R17 | `tests/integration/tests/owner_config.rs::an_error_in_the_init_is_said_with_its_file_and_line_and_edom_keeps_its_keys`, `::a_syntax_error_is_said_with_its_line_too` |
| R18 | unchecked (failure path) |
| R19 | `lisp/runtime/tests/client-test.rkt::"registration does not wait for replies, so a core that answers after ready works"`, `::"rejected registrations are reported, not raised"`; the distribution's emacs_names_of_keymaps_bind_and_refused_registrations_are_said |
| R20 | `lisp-host/tests/fake_peer.rs::a_flood_of_queries_cannot_hold_invoke_past_its_deadline`, `::a_slow_command_returns_at_the_budget_not_when_a_late_timer_fires` |
| R21 | `lisp-host/tests/fake_peer.rs::peer_disconnect_mid_invoke_fails_it_and_marks_the_host_dead`; `no-lisp` unchecked |
| R22 | unchecked |
| R23 | unchecked |
| R24 | `tests/integration/tests/remote_control.rs::eval_runs_as_the_principal_under_its_grants_and_is_undone`; `lisp/init/tests/remote-control-test.rkt::"it runs as the principal, not as the owner"` |
| R25 | `lisp-host/tests/fake_peer.rs::invoke_edits_through_transactions_and_undoes_as_one_step`, `::done_with_an_error_fails_the_command_and_shows_the_message`; `tests/integration/tests/hooks_modes.rs::post_command_hook_runs_once_a_command_and_not_for_what_its_functions_run` |
| R26 | `lisp-host/tests/fake_peer.rs::a_slow_command_goes_to_the_background_and_typing_continues`; `tests/integration/tests/lisp.rs::a_command_over_budget_does_not_block_input` |
| R27 | `lisp-host/tests/fake_peer.rs::done_for_a_background_invoke_arriving_during_a_later_invoke_completes_the_older_one`, `::requests_outside_any_invoke_are_served_by_pump`, `::background_invokes_fail_when_the_peer_goes_away`, `::the_waker_is_called_when_a_message_arrives`; the slice bound is unchecked |
| R28 | `lisp-host/tests/fake_peer.rs::a_background_command_that_fails_later_is_reported_by_pump`, `::a_background_command_that_finishes_replaces_its_notice` |
| R29 | unchecked (ordering); ignored unknown `done` unchecked |
| R30 | `lisp-host/tests/protocol3.rs::a_command_that_prompts_returns_at_once_with_its_prompt_open`; `tests/integration/tests/lisp_prompts.rs::a_prompt_returns_its_answer_and_input_never_waits_for_it` |
| R31 | `tests/integration/tests/lisp_prompts.rs::a_prompt_returns_its_answer_and_input_never_waits_for_it`, `::c_g_at_a_lisp_prompt_is_quit_which_condition_case_catches` |
| R32 | `lisp-host/tests/protocol3.rs::a_command_that_ends_before_its_nested_command_leaves_nothing_waiting` |
| R33 | `lisp-host/tests/fake_peer.rs::keyboard_quit_cancels_a_command_running_in_the_background` |
| R34 | `lisp-host/tests/fake_peer.rs::keyboard_quit_cancels_a_command_running_in_the_background`; hook runs cancelled unchecked |
| R35 | `lisp/runtime/tests/tree-test.rkt::"cancel stops a running command and one that has not started"`, `::"a command blocked on a reply can be cancelled"` |
| R36 | `lisp/runtime/tests/protocol3-test.rkt::"cancelling the command a key ran stops the command it is running, inside out"`; `lisp-host/tests/protocol3.rs::a_nested_lisp_command_cannot_hold_the_host_and_cancel_ends_the_whole_chain` |
| R37 | `lisp-host/tests/protocol3.rs::lisp_commands_nest_up_to_the_limit_and_no_deeper`, `::a_lisp_command_runs_lisp_commands_and_all_of_it_is_one_undo_step`, `::a_native_command_run_from_lisp_joins_the_undo_step_of_the_lisp_command` |
| R38 | `lisp/runtime/tests/protocol3-test.rkt::"a Lisp command runs a Lisp command through the core: nested, in order, each in its own context"`, `::"an invoke for a run-command nobody waits on any more is answered, not run"` |
| R39 | unchecked |
| R40 | `lisp-host/tests/fake_peer.rs::hooks_are_sent_only_after_a_subscription_and_carry_tree_changes`, `::named_events_reach_the_handlers_subscribed_until_they_are_removed`, `::removing_the_last_after_change_function_stops_keeping_changes` |
| R41 | `tests/integration/tests/hooks_modes.rs::a_hooks_functions_have_its_buffer_current_edit_it_and_run_commands`; `Error running` log unchecked |
| R42 | unchecked |
| R43 | `lisp/runtime/tests/client-test.rkt::"hooks reach their handlers in order; unknown hooks and tags are ignored"`; `lisp/runtime/tests/tree-test.rkt::"a hook's run: its functions have its buffer current, edit it and run commands"`; failure message unchecked |
| R44 | `lisp/runtime/tests/tree-test.rkt::"a hook's run that says where point is: its functions know it without asking"` (the fresh case only) |
| R45 | `lisp/runtime/tests/client-test.rkt::"settings: defined with their value back, read, and followed when set (protocol 10)"`; reader-thread application unchecked |
| R46 | `lisp/runtime/tests/store-package-test.rkt::"#:config runs once its package has loaded, once (decision 0082)"` |
| R47 | `lisp-host/tests/fake_peer.rs::undecodable_and_oversized_frames_mark_the_host_dead`, `::peer_disconnect_mid_invoke_fails_it_and_marks_the_host_dead`, `::background_invokes_fail_when_the_peer_goes_away`; `lisp-host/tests/spawn.rs::a_killed_runtime_is_noticed_reaped_and_can_be_restarted` |
| R48 | `lisp-host/tests/fake_peer.rs::malformed_requests_get_bad_message_and_unknown_tags_are_ignored`, `::a_malformed_done_with_an_id_fails_that_invoke`; `lisp-host/tests/protocol3.rs::malformed_version_3_requests_are_answered_with_bad_message` |
| R49 | `lisp/runtime/tests/client-test.rkt::"a broken frame ends the session with a reason"`, `::"an unknown command and a malformed invoke are answered with done (error ...)"`, `::"a malformed reply fails the request it answers instead of hanging it"`, `::"the invoke loop returns when the core closes the socket"`, `::"a command blocked on a reply is released when the socket closes"`; `lisp/runtime/tests/main-test.rkt::"a broken frame from the core exits 1"` |
| R50 | unchecked (absence of automatic restart) |
| R51 | `lisp-host/tests/spawn.rs::a_killed_runtime_is_noticed_reaped_and_can_be_restarted`; `tests/integration/tests/use_package.rs` (uses `restart_lisp`); `tests/integration/tests/owner_config.rs::restart_lisp_forgets_what_only_the_old_runtime_defined` |
| R52 | `tests/integration/tests/owner_config.rs::reload_init_leaves_no_stale_keys_and_puts_edoms_back`, `::reload_init_keeps_a_setting_the_owner_changed_by_command`; `tests/integration/tests/lisp_hooks.rs::a_lisp_hook_runs_on_its_event_until_disabled_removed_or_reloaded` |
| R53 | unchecked |
| R54 | `lisp-host/tests/fake_peer.rs::a_peer_that_never_reads_replies_cannot_block_the_host` |
| R55 | unchecked |
| R56 | `tests/integration/tests/lisp_command_latency.rs::native_keys_send_the_runtime_nothing` |
| R57 | `lisp/runtime/tests/client-test.rkt::"gc-pause is sent for each collection"`, `::"frames from the GC monitor and from commands do not interleave"`; `lisp-host/tests/fake_peer.rs::gc_pauses_are_collected_in_order`; the 65536 cap unchecked |
| R58 | `lisp-host/tests/fake_peer.rs::a_slow_command_returns_at_the_budget_not_when_a_late_timer_fires` |
| R59 | `lisp/runtime/tests/client-test.rkt::"frames from the GC monitor and from commands do not interleave"` |
| R60 | `lisp/runtime/tests/client-test.rkt::"invokes that arrive while a command runs are queued and run in order"` |
| R61 | `lisp/runtime/tests/minibuffer-test.rkt::"a read parks the command, others run meanwhile, and the answer returns to it"`, `::"a hook function asks: it parks, others run, and the rest of the hook runs after"`, `::"a pure command may not ask, nor may code outside a command, and one prompt is open at a time"` |
| R62 | `tests/integration/tests/processes.rs::describe_key_names_the_package_that_defined_a_command`; `lisp/runtime/tests/package-test.rkt::"a procedure a package leaves to others runs as the package"` |
| R63 | `lisp/runtime/tests/package-test.rkt::"a value a package raises is printed under its guard, never as the owner (SEC-0081)"`, `::"an abort to the default prompt ends on the package's thread, under its guard"`, `::"breaks reach the package's thread, and come back as breaks"`, `::"a package's flush callback never runs as the owner"` |
| R64 | `lisp/runtime/tests/client-test.rkt::"a command that raises: done (error ...), queued edits dropped, flushed ones kept"`, `::"an uncaught error reply becomes done (error kind message)"`, `::"a rejected batch applies nothing and surfaces at the flush"`, `::"an unknown command and a malformed invoke are answered with done (error ...)"` |
| R65 | `lisp/init/tests/remote-control-test.rkt::"it may not leave code behind"`, `::"it runs as the principal, not as the owner"`; memory limit unchecked |
| R66 | `lisp/runtime/tests/tree-test.rkt::"a hook's run cancelled while it is still queued never runs (protocol 6, cancel)"` |
| R67 | `tests/integration/tests/owner_config.rs::restart_lisp_forgets_what_only_the_old_runtime_defined`; the spawn-error reset unchecked |
| R68 | `lisp/runtime/tests/wire-test.rkt::"nesting is limited as in the Rust reader"`, `::"oversized frames are rejected without reading the payload"`; `protocol/src/frame.rs::oversized_length_is_rejected_without_allocating`; `protocol/src/sexp.rs::rejects_excessive_nesting`; `protocol/src/sexp/properties.rs::nesting_stops_at_the_limit_however_deep_the_input`; the send-side refusal unchecked |
| R69 | `lisp/runtime/tests/wire-test.rkt::"Lisp -> core messages encode exactly as the Rust crate encodes them"` (the cut); the replacement `done` unchecked |
| R70 | `lisp/runtime/tests/client-test.rkt::"a very large edit queue is flushed in several batches of the same invoke"`; the single oversized insert unchecked |
| R71 | `lisp/runtime/tests/package-test.rkt::"plain values cross as they are; others are printed"`; the 100,000-part budget and the 1,000-character cut unchecked |
| R72 | untested (the cuts and the memory limit) |
| R73 | untested |
| R74 | `lisp/runtime/tests/client-test.rkt::"hooks reach their handlers in order; unknown hooks and tags are ignored"` (partly: unknown ids) |
| R75 | untested |
| R76 | `lisp/runtime/tests/tree-test.rkt::"a command blocked on a reply can be cancelled"`; `lisp/control/tests/control-test.rkt::"unwind-protect runs its unwind forms however the body ends"` (no break); a `t` handler passing a break unchecked |
| R77 | `lisp/runtime/tests/elisp-dynamic-test.rkt::"a guarded package's code sees the owner's dynamic binding, and the owner its"`, `::"a binding made on a guarded package's thread is undone when it signals or throws"`; `lisp/runtime/tests/package-test.rkt::"breaks reach the package's thread, and come back as breaks"` |
| R78 | `lisp/control/tests/control-test.rkt::"each principal has its own match data, and the owner one"`; `lisp/runtime/tests/elisp-dynamic-test.rkt::"elisp-lite's match data is one, as Emacs's: a package's match is the caller's"` |
| R79 | the transitions one by one: R4, R10 to R16 and R47's tests; the whole machine unchecked |
| R80 | `tests/integration/tests/owner_config.rs::restart_lisp_forgets_what_only_the_old_runtime_defined` (definitions); remote-control requests and prompts across a restart unchecked |
| R81 | `tests/integration/tests/owner_config.rs::reload_init_leaves_no_stale_keys_and_puts_edoms_back` (keys); the shadowed native and the stub unchecked |
| R82 | `lisp/runtime/tests/package-test.rkt::"a value a package raises is printed under its guard, never as the owner (SEC-0081)"`, `::"a chaperoned exception's accessor runs under the package's guard"`, `::"an abort to the default prompt ends on the package's thread, under its guard"`, `::"a procedure a package leaves to others runs as the package"`; `lisp/runtime/tests/elisp-lambda-guard-test.rkt` (every case); `lisp/init/tests/remote-control-test.rkt::"a value a package made prints as remote control, not as the owner (SEC-0081)"` |
| R83 | `lisp/runtime/tests/package-test.rkt::"a package cannot reach the runtime's sockets, client or Elisp internals"`, `::"a package cannot use ffi/unsafe or claim to be another package"` |
| R84 | `lisp/runtime/tests/package-test.rkt::"connecting to a Unix socket asks the guard"`, `::"a link in a package's directory does not reach outside it"`, `::"a package cannot run programs"`, `::"a package has no network unless granted"`, `::"a package may not read the owner's files, and the core is told"` |
| R85 | untested |
| R86 | `lisp/runtime/tests/elisp-guard-test.rkt::"guarded code sees the environment without its secrets"`; `core/tests/grants.rs::a_guarded_package_runs_its_programs_in_the_owners_environment`; Racket's `getenv` in a `--package` file unchecked |
| R87 | `lisp/runtime/tests/package-test.rkt::"a package's flush callback never runs as the owner"` |
| R88 | `lisp/runtime/tests/package-test.rkt::"a package's exit and custodian-shutdown-all do not end the runtime"` |
| R89 | `lisp/init/tests/remote-control-test.rkt::"it may not leave code behind"`, `::"nothing but the control Lisp, whose code may not reach Racket's"`; `tests/integration/tests/remote_control.rs::eval_runs_as_the_principal_under_its_grants_and_is_undone` |
| R90 | `core/tests/principals.rs` (SEC-0091's families); the `(unknown)` principal unchecked |
| R91 | R20's and R27's tests |
| R92 | `tests/integration/tests/owner_config.rs::the_compiled_init_is_kept_by_digest_and_a_changed_file_never_runs_from_it`, `::a_cache_directory_others_can_change_is_not_used`; a corrupt entry unchecked |
| R93 | untested (a statement of where the guard is specified) |
| R94 | untested (D9) |
| R95 | `lisp/runtime/tests/package-test.rkt::"a guarded package may not declare a module under another's name"` |
| R96 | `lisp/runtime/tests/package-test.rkt::"a guarded call does not get the namespace the caller evaluates in"`, `::"a guarded call does not get the caller's blanket grants"` |
| R97 | `lisp/runtime/tests/package-test.rkt::"a package's exit and custodian-shutdown-all do not end the runtime"` |
| R98 | `lisp/runtime/tests/client-test.rkt::"the event queue takes and gives each event in a time its length does not grow"` (part 3); the timers' and process output's bounds untested (D13) |

Unchecked, wholly or in a named part: R3, R7 (part), R8 (part), R12 (part), R13 (part),
R14 (part), R18, R21 (part), R22, R23, R27 (part), R29, R34 (part), R39, R41 (part), R42,
R43 (part), R44 (part), R45 (part), R50, R53, R55, R57 (part), R65 (part), R67 (part).
Of the rules added on 2026-11-21: R69, R72, R73, R75, R85 wholly; R68, R70, R71, R74,
R76, R79, R80, R81, R86, R90, R92 in part (14 of 25 rules with an untested part). Of the
second pass's: R93 to R98 wholly.
Of the third pass's (2026-11-22): R99 to R102 wholly.

| Rule | Test |
|---|---|
| R99 | `lisp/runtime/limits.rkt::"the soft limit is raised to 4096, or the hard limit"`, `lisp/runtime/tests/package-test.rkt::"a guarded package holds at most 256 files open, and the runtime opens on"` |
| R100 | untested (D15) |
| R101 | untested (D16) |
| R102 | `lisp/runtime/tests/owner-test.rkt::"a file checked under one form of its name loads when required under the other"` |
| R103 | `lisp/runtime/tests/package-language-test.rkt::"a guarded package in a Racket language is refused, before any of it runs"`, `::"a control Lisp package loads, and may not reach Racket through a sibling file"`, `::"a compiled file a package left in its directory is never loaded"`, `::"the language is the one named at the start, after comments"`, `::"the sandboxed runtime allows every language"`; `tests/integration/tests/sandbox.rs::a_place_a_guarded_package_starts_in_the_sandbox_is_held_by_the_os` |

Of the fourth pass's (2026-11-22): R104 and R105 untested.

| Rule | Test |
|---|---|
| R104 | `lisp-host/src/conn.rs::tests::a_runtime_that_stops_reading_is_disconnected_at_the_bound` |
| R105 | `lisp-host/src/session.rs::tests::one_pump_slice_bounds_both_runtimes` |
| R106 | `lisp/runtime/tests/main-test.rkt::"the owner's runtime loads no --package file: guarded code runs only in the sandbox"`, `tests/integration/tests/boundary.rs::the_owners_runtime_loads_no_guarded_package` |
| R107 | `tests/integration/tests/boundary.rs::remote_eval_runs_in_a_sandboxed_runtime_of_its_own` |
| R108 | `tests/integration/tests/boundary.rs::an_init_files_library_runs_as_the_owner_only_once_approved`, `::a_load_path_package_runs_in_the_sandbox_unless_approved` |

### Tests to tag

The first pass's "None" was not so: these cited tests carry no `spec:` comment for the
rules they are cited for (found in the second pass; tagging them is a code change):

- `lisp/control/tests/control-test.rkt::"each principal has its own match data, and the owner one"`: R78
- `lisp/control/tests/control-test.rkt::"unwind-protect runs its unwind forms however the body ends"`: R76
- `lisp/init/tests/remote-control-test.rkt::"a value a package made prints as remote control, not as the owner (SEC-0081)"`: R82
- `lisp/init/tests/remote-control-test.rkt::"it may not leave code behind"`: R89
- `lisp/init/tests/remote-control-test.rkt::"nothing but the control Lisp, whose code may not reach Racket's"`: R89
- `lisp/runtime/tests/client-test.rkt::"a very large edit queue is flushed in several batches of the same invoke"`: R70
- `lisp/runtime/tests/client-test.rkt::"hooks reach their handlers in order; unknown hooks and tags are ignored"`: R74
- `lisp/runtime/tests/elisp-dynamic-test.rkt::"a binding made on a guarded package's thread is undone when it signals or throws"`: R77
- `lisp/runtime/tests/elisp-dynamic-test.rkt::"a guarded package's code sees the owner's dynamic binding, and the owner its"`: R77
- `lisp/runtime/tests/elisp-dynamic-test.rkt::"elisp-lite's match data is one, as Emacs's: a package's match is the caller's"`: R78
- `lisp/runtime/tests/elisp-guard-test.rkt::"guarded code sees the environment without its secrets"`: R86
- `lisp/runtime/tests/package-test.rkt::"a chaperoned exception's accessor runs under the package's guard"`: R82
- `lisp/runtime/tests/package-test.rkt::"a link in a package's directory does not reach outside it"`: R84
- `lisp/runtime/tests/package-test.rkt::"a package cannot reach the runtime's sockets, client or Elisp internals"`: R83
- `lisp/runtime/tests/package-test.rkt::"a package cannot run programs"`: R84
- `lisp/runtime/tests/package-test.rkt::"a package cannot use ffi/unsafe or claim to be another package"`: R83
- `lisp/runtime/tests/package-test.rkt::"a package has no network unless granted"`: R84
- `lisp/runtime/tests/package-test.rkt::"a package may not read the owner's files, and the core is told"`: R84
- `lisp/runtime/tests/package-test.rkt::"a package's flush callback never runs as the owner"`: R87
- `lisp/runtime/tests/package-test.rkt::"a procedure a package leaves to others runs as the package"`: R82
- `lisp/runtime/tests/package-test.rkt::"a value a package raises is printed under its guard, never as the owner (SEC-0081)"`: R82
- `lisp/runtime/tests/package-test.rkt::"an abort to the default prompt ends on the package's thread, under its guard"`: R82
- `lisp/runtime/tests/package-test.rkt::"breaks reach the package's thread, and come back as breaks"`: R77
- `lisp/runtime/tests/package-test.rkt::"connecting to a Unix socket asks the guard"`: R84
- `lisp/runtime/tests/package-test.rkt::"plain values cross as they are; others are printed"`: R71
- `lisp/runtime/tests/tree-test.rkt::"a command blocked on a reply can be cancelled"`: R76
- `lisp/runtime/tests/wire-test.rkt::"Lisp -> core messages encode exactly as the Rust crate encodes them"`: R69
- `lisp/runtime/tests/wire-test.rkt::"nesting is limited as in the Rust reader"`: R68
- `lisp/runtime/tests/wire-test.rkt::"oversized frames are rejected without reading the payload"`: R68

## 10. Divergences

- **D5** Invariant 5 (the project brief) says Lisp runs "with time budgets and can be preempted".
  Nothing preempts a background command by itself: `deadline-ms` is advisory (R23), and
  a command stops only by its own `done`, a `cancel` (which the host sends only for
  `keyboard-quit`, R34), or the runtime's death. A runaway background command delays
  every later Lisp command, hook run and process callback (R60) until `C-g`.
  Code with no invoke id (a process callback, a setting watcher, a package's load or
  `#:config`, an init file; R75) cannot be cancelled at all: one that does not end holds the
  invoke loop until the runtime is restarted (`run-process-event!`, `setting-changed!` and
  `run-load-package!` in `lisp/runtime/client.rkt` never call `set-running!`). A guarded
  Racket package can also disable breaks (`parameterize-break #f`) in its own code.
- **D7** Resolved (security round 2), reproduced: `call-guarded` runs a package's code
  under a custodian of the package's own (made under the runtime's) and an `exit-handler`
  that raises, so `exit` and `custodian-shutdown-all` of its `current-custodian` end only
  the package's own threads and ports.
- **D8** No guarded package has a memory limit (only remote `eval`, R72): unbounded
  allocation, or recursion after setting elisp-lite's `max-lisp-eval-depth` to nil (an
  ordinary variable, elisp-lite.md D12), grows the runtime until macOS kills it; the session
  then runs without Lisp. R82 to R90 do not cover availability. The same gap is
  security/broker.md R43 and D10, which require a 512 MiB limit per package; the package
  custodians D7 added (`package.rkt:287-292`) carry no limit.

- **D9** Resolved by the sandbox (SEC-0148, SEC-0150): outside the sandbox a guarded module
  is written in the control Lisp or elisp-lite, which cannot name `'#%place` (elisp-lite.md
  R113), so no guarded Racket code runs in the owner's runtime (R103); in the sandboxed
  runtime a place still starts with the default guard, and the operating system's profile
  holds it: the place's read of a key is refused with EPERM
  (`tests/integration/tests/sandbox.rs::a_place_a_guarded_package_starts_in_the_sandbox_is_held_by_the_os`,
  [security/broker.md](../security/broker.md) R62 to R67). R94 itself stays unmet inside a
  process; what a place reaches in the sandbox is what the sandbox reaches. As found: (second pass; reproduced in the third security round) R94: nothing
  refuses a place to guarded code, and nothing in Racket CS 9.3 can, in the runtime's
  process. Reproduced against a weaker inspector too: `dynamic-place` of the primitive
  module `'#%place` is not a protected export (only `racket/place`'s is), and a worker
  module written in `'#%kernel` that `'#%place`'s `dynamic-place` starts reads `/etc/hosts`
  under a guard that refuses it. What was tried and why it does not hold: (1) a module name
  resolver that refuses `'#%place`: guarded code installs its own resolver (a plain
  parameter) or passes a resolved module path to `dynamic-require`, and the registry answers;
  (2) a module registry without `'#%place` for guarded code: every registry holding
  `racket/base` holds it (`racket/private/pre-base` requires `'#%builtin`, which requires
  `'#%place`), and attaching `racket/base` to a registry where a stub `'#%place` is declared
  fails ("a different declaration is already in the destination namespace"); redeclaring
  it is refused ("cannot redeclare cross-phase persistent module"); (3) the security guard:
  `dynamic-place` asks it only `current-directory #f (exists)`, which every
  `(current-directory)` asks too; (4) a memory-limited custodian does not stop a place.
  Futures are not a way out for code that touches its own: a future's blocking work runs
  with the parameterization of the thread that touches it, the guarded thread's; a future
  the owner's code touched would run as the owner, which needs the owner to call `touch` on
  a package's value (nothing in the runtime does). Meeting R94 needs either the process
  sandbox ([security/broker.md](../security/broker.md)'s Seatbelt spike) or refusing guarded
  Racket code altogether (store packages written in Racket, `--package FILE.rkt`); the
  owner's configuration uses neither. As first found: `guarded-denied-libraries`
  (`lisp/runtime/package.rkt:770-771`) names only the GUI libraries, and `call-guarded`
  (`package.rkt:299-346`) knows nothing of places. Reproduced in plain Racket 9.3 (not
  against the runtime): under a security guard that refuses `/etc/hosts`, `(dynamic-place
  worker 'start)` of a module in a directory the guard lets the code read runs `worker` with
  the default guard, and it reads `/etc/hosts`. A guarded Racket package (`--package` FILE, or
  a store package in Racket) that names one of its own files therefore runs with the owner's
  rights and the runtime's inspector: files, network, programs, `ffi/unsafe`. Elisp and
  control-Lisp packages have no way to name `racket/place` that is known (elisp-lite.md
  R113).
- **D10** Resolved (security round 3, SEC-0131), reproduced: guarded code's `current-eval`
  refuses to evaluate while `current-module-declare-name` names a module outside the
  package's own directory, and its `current-load/use-compiled` declares every library from
  its file with the runtime's evaluator, load handler, resolver and inspector, so handlers
  the package set cannot put another body in a library's place (`package.rkt`,
  `guarded-eval`, `guarded-loader`, `declare-library!`). Tested: `package-test.rkt` "a
  guarded package may not declare a module under another's name". As first found: (second
  pass) R95: no load path stops a guarded package from declaring a module
  under another's name. `current-module-declare-name` and `eval` of a `module` form go
  around the load handlers (`install-store-guard!`, `package.rkt:736-766`; the owner guard,
  `owner.rkt:184-204`), which are the only places a digest or a package's directory is
  checked. Modules the runtime instantiates late, as the owner: `elisp-lite/package`
  (`package.rkt:635`, `:821`; `lisp/control/main.rkt:1297`), `elisp-lite/data`
  (`package.rkt:727`), `racket/os` (`lisp/elisp-lite/data.rkt:750`), and any library the
  owner's evaluated text requires for the first time. Reproduced in plain Racket 9.3 (not
  against the runtime): a thread under a weaker inspector and a guard that refuses `/etc`
  declared `racket/date`'s resolved name; the main thread's later `dynamic-require` of
  `racket/date` ran the planted body under the main thread's guard, which read `/etc/hosts`.
- **D11** Resolved (security round 3, SEC-0131), reproduced: `call-guarded` starts the
  callee with `current-blanket-access` empty and with a namespace of the package's own that
  shares the runtime's module registry (`package-namespace`); `eval-region` of a guarded
  package's text evaluates in a control namespace of that package's (`lisp/init/eval.rkt`,
  `control-namespace`). Tested: `package-test.rkt` "a guarded call does not get the
  namespace the caller evaluates in", "a guarded call does not get the caller's blanket
  grants". As first found: (second pass) R96: `call-guarded` (`package.rkt:331-342`) captures the caller's
  parameterization with only the guard, inspector, custodian, exit handler, plumber,
  environment and `current-package` replaced, so `current-blanket-access`
  (`package.rkt:212`, read by the guard at `:220` and `:252`) and `current-namespace` pass
  to the callee. `remote-eval-text` (`lisp/init/remote-control.rkt:142`) sets the blanket
  around code that could call another principal's procedure, and `eval-region`
  (`lisp/init/eval.rkt:199`) makes the owner's one session namespace current around the
  owner's forms, which may call a guarded package's procedure. No path from remote `eval`
  to another principal's procedure is known; the namespace path needs only that the owner
  evaluate a call of a package's function. Reproduced in plain Racket 9.3 for the
  namespace: a weaker-inspector thread given the namespace replaced a top-level `helper`,
  and the main thread's next `(helper)` ran the replacement.
- **D12** Resolved (third round, 2026-11-22): `call-guarded` refuses a package whose custodian is shut down with `package-stopped`. As found: (second pass) R97: `package-custodian` (`package.rkt:288-292`) returns the
  package's custodian even after it was shut down, so every later `call-as-package` of that
  package fails in `thread` with `thread: the custodian has been shut down` (checked in plain
  Racket 9.3); nothing says `package-stopped`, and nothing tells the owner. The package's
  commands, hooks and timers stay registered and fail one by one.
- **D13** Resolved in part (third round, 2026-11-22): (3) the queue is two lists, front and reversed back, so putting and taking cost constant time (amortised). (1) and (2) are open: the core learns nothing of when a timer's run is answered (a hook call has no completion the core keeps), and a bound on queued process output needs the core to hold output until the callback takes it, a protocol change. As found: (second pass) R98: (1) `run_due_timers` (`core/src/timers.rs:217-239`) queues a
  run of every due timer without asking whether the last one has answered, so a repeating
  timer (at least 10 ms, `MIN_REPEAT`) whose function takes longer than its repeat queues
  runs without bound, up to 100 timers per package (`MAX_TIMERS_PER_PRINCIPAL`); (2) the
  runtime's reader thread queues `process-output` with no limit
  (`lisp/runtime/client.rkt:234-235`), so a process that writes faster than its Lisp
  callback grows the runtime's memory; (3) `queue-put!` (`client.rkt:127-130`) appends to a
  list, so each event costs time in the queue's length, on the reader thread that also
  delivers every running command's replies: a backlog of n events costs O(n^2) and slows
  every query meanwhile. The host's flow control (R54) is never engaged, since the reader
  reads as fast as frames arrive.
- **D14** Resolved (SEC-0153): the runtime raises its soft `RLIMIT_NOFILE` to 4,096 (or the hard limit) at start (`runtime/limits.rkt`, through the FFI in the runtime's own code); the guard refuses a guarded package's open, connect or listen while its custodian (with those below it) manages 256 ports, TCP listeners or UDP sockets (`check-port-count!`), with `WHO: P has 256 files open`. The host does not raise the limit, so a runtime started otherwise than by `main.rkt` keeps what it inherits. As found: (third pass, 2026-11-22) R99: nothing in the runtime, the host or the shell
  raises the descriptor limit (no `setrlimit`, `RLIMIT_NOFILE` in `lisp/`, `lisp-host/src/`,
  `shell/src/`, `engine/src/` or `core/src/`), and nothing counts a package's open ports: the
  package custodians (`lisp/runtime/package.rkt:286-292`) carry no limit, and the guard
  (`:214-249`) checks paths, not counts. A guarded package that opens a file of its own
  directory 250 times without closing it leaves the runtime unable to open anything else.
  The core's own descriptors (terminals, watches, sockets) are other parts'.
- **D15** (third pass) R100: the runtime requires modules late from the files under its
  root: `elisp-lite/package` (`lisp/runtime/package.rkt:730`, `:908`;
  `lisp/control/main.rkt:1300`), `elisp-lite/data` (`package.rkt:813`) and `racket/os`
  (`lisp/elisp-lite/data.rkt:750`). Nothing checks that those files are the ones it started
  from. Found by reading; what Racket does with a replaced `.zo` whose imports are already
  instantiated is not reproduced.
- **D16** (third pass) R101: the host runs `racket` from `PATH` (`lisp-host/src/lib.rs:102`,
  `child.rs:186`), which the bundle's `tools-path` puts first (`shell/src/run.rs:1069-1099`),
  so the skew needs that directory gone or replaced (a Nix store path collected, `--dev-lisp`
  with another Racket). What the owner then sees is whatever Racket raises reading a `.zo` of
  another version, as `[lisp]` lines and `Running without Lisp ...: the runtime exited (1)`;
  not checked.
- **D17** Resolved (SEC-0154), reproduced: `normal` (`lisp/runtime/owner.rkt`) puts every path in NFC before it is compared or used as a key, so a file the host listed in NFD and the init requires in NFC loads as checked. As found: (third pass) R102: `install-owner-guard!` keys `owner-files` by
  `(path->string (normal path))` (`lisp/runtime/owner.rkt:187-188`) and `check-manifest!`
  looks the requiring path up the same way (`:59-64`); `normal` (`:46-47`) does no Unicode
  normalization. Owner files with ASCII names (the owner's today) are not affected.

Fourth pass (2026-11-22). Checked against the code: D14 (`check-port-count!`,
`lisp/runtime/package.rkt:254-258`, called on every open, connect and listen of a guarded
package, `:283`, `:305`), D17 (`string-normalize-nfc` in `normal`,
`lisp/runtime/owner.rkt:53`) and D9's containment (R103's `check-guarded-language!`, used by
the store's loader, `package.rkt:956-957`) hold, and their cited tests exist. None reopened.
R46 and the stderr report of a failed `#:config` hold in the owner's runtime for a package
the sandbox loaded too (`lisp/runtime/client.rkt:1606-1617`), with what packages R114 adds.

- **D18 (R104).** Resolved (round 5, 2026-11-22): `send_on` (`lisp-host/src/conn.rs`) ends the connection with "the runtime stopped reading: N bytes wait for it" when a frame would take the outbox past 64 MiB, for replies, hooks and every notification alike (SEC-0161). As found: `Connection::send` (`lisp-host/src/conn.rs:156-172`) appends every frame
  to the outbox with no bound; only `pump`'s serving of requests looks at `congested`
  (`lisp-host/src/host.rs:781`). `send_hooks` (`host.rs:1045-1075`), `send_process_events`,
  `send_grants` and `send_settings` (`:793-796`) send whatever is queued at every pump. A
  runtime that subscribed to after-change and stops reading makes the editor keep every
  transaction's summary from then on. Found by reading.
- **D19 (R105).** Resolved (round 5, 2026-11-22): `Session::pump` takes the owner's host's slice for both: the owner's runtime is served for up to the whole slice, the sandbox for what is left, at most half (`LispHost::pump_within`, SEC-0161). As found: Each host's `pump` keeps its own slice (`lisp-host/src/host.rs:779-785`,
  `DEFAULT_PUMP_SLICE`, 4 ms), and `Session::pump` pumps the owner's host and then the
  sandbox's (`lisp-host/src/session.rs:742-744`): with the sandbox flooding, one pump holds
  the editor's thread for up to 8 ms plus a message each, and the sandbox's requests are
  served every frame as fully as the owner's. The latency gate with `EDOM_BENCH_SANDBOX=1`
  runs no flooding package. Found by reading.

### Ninth pass (2026-11-24)

No divergence of this file was marked resolved in round 8.

- **D20 (R90; high).** R90's "a request a guarded principal makes MUST be checked by the
  core for that principal" fails in the owner's runtime for the requests of a hook's run
  and of work outside an invoke: `ops`, `query` and a hook function's `read-from-minibuffer`
  name no package, the run has no principal, and the host's floor there is the owner
  ([principals](../security/principals.md) D26, R57). R90's test is
  `core/tests/principals.rs`'s families, which set the principal in the core and never pass
  through the host (principals D28). Found by reading.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D20** Resolved (principals SEC-0166, R57): a hook's run and work outside an invoke prove
  no principal; each request names its package. Tested through the real runtime
  (`tests/integration/tests/boundary.rs`) and in Racket
  (`lisp/runtime/tests/package-test.rkt::"a thread a guarded package starts runs as the package"`).
