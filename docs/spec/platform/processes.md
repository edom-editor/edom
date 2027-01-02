# Processes

## 1. Scope

This part is responsible for running programs: how a program is named (`ProcessCommand`), the
three ways to start one (to read what it prints, with all three standard streams as pipes,
or on a pseudo-terminal), killing it, how its end is reported, the long-running children the
editor holds and their events, the protocol requests and notifications that let the Lisp
runtime run programs (protocol version 4: `process-start`, `process-send`, `process-close`,
`process-kill`, `process-output`, `process-exit`), the control Lisp's `start-process`, and the
command `terminal-run`.

It is not responsible for:

- whether a start is allowed, the `PATH` a program is looked up on, the environment a child
  gets beyond what is stated here, a start made on behalf of another principal, and the hold
  on project code after remote control's `open`: `spec/security/broker.md`;
- who the principal of a request is: `spec/security/principals.md`;
- grants and trusted directories themselves: `spec/security/grants-trust.md`;
- the project environments computed from direnv (the envrc package): only how long a start
  waits for one is stated here;
- what a terminal does with a program's output, its keys, and the daemon of terminal
  sessions (edom-ptyd): `spec/platform/terminals.md`;
- what the pickers, the language client, vc, Agda's and helia's front ends do with their
  children.

## 2. Terms

- **Child**: a program the core started.
- **Choke point**: `ProcessAccess`, the one value through which the core starts every child.
- **Runner**: a `ProcessRunner`, which starts programs: `RealProcesses` (the operating system)
  or `MemProcesses` (scripted programs for tests).
- **Read-only child**: started with `spawn`: no standard input, standard output read by the
  caller.
- **Piped child**: started with `spawn_piped`: standard input, output and error each a pipe.
- **Pty child**: started with `spawn_pty`: its three standard streams are the slave side of a
  new pseudo-terminal.
- **Held process**: a piped child the editor holds (`Editor::start_process`), named by a
  `ProcessId`.
- **Inbox**: where the reader threads of held processes leave their events for the editor's
  thread.
- **Pump**: one turn of the Lisp host's loop (`LispHost::pump`), and the session's call after
  each key, which sends process events to the runtime.
- **Connection**: one running Lisp runtime and the host that talks to it.
- **Cell**: one character position of a terminal; sizes of terminals are in cells (columns by
  rows).
- **MiB**: 1,048,576 bytes; **KiB**: 1,024 bytes.

## 3. Interface

### Rust (`edom_core`, re-exported by `edom_api` where packages use it)

- `ProcessCommand { program, args, dir, env, unset, pty, code_from }`, built with
  `ProcessCommand::new(program)`, `.arg`, `.args`, `.dir`, `.env(name, value)`,
  `.env_remove(name)`, `.on_pty(cols, rows)`, `.runs_code_from(dir)`.
  - `program`: a name looked up on `PATH`, or a path (a string with more than one path
    component).
  - `dir`: the working directory; the editor's own when `None`.
  - `env`: variables set on top of the editor's environment; `unset`: variables of the editor's
    environment left out.
  - `pty`: run on a pseudo-terminal of this size (`TerminalSize { cols, rows }`, cells).
  - `code_from`: the program runs code from this directory (`spec/security/broker.md`).
- `ProcessErrorKind`: `NotFound`, `Denied`, `NotGranted`, `Failed`. `ProcessError { kind,
  message }`, displayed as its message.
- `Exit { code: Option<i32>, stderr: String }`; `STDERR_LIMIT = 65536` (bytes).
- `ProcessHandle` (`kill`, `wait`), `PtyHandle` (`resize`, `signal`, `foreground`),
  `ProcessSignal` (`Interrupt`, `Terminate`, `Hangup`, `Kill`).
- `Child { output, handle }`, `PipedChild { stdin, stdout, stderr, handle }`,
  `PtyChild { output, input, handle }`.
- `ProcessRunner` (`spawn`, `spawn_pty`, `spawn_piped`, `installed`); `RealProcesses`;
  `MemProcesses` with `FakeRun`, `FakePiped`, `FakeTerminal`.
- `Principal::Core(feature)` and `Principal::Lisp { package, command }`
  (`spec/security/principals.md`).
- `ProcessAccess::spawn_as(command, principal)`, `spawn_piped(command, principal)`,
  `check(command, principal)`, `installed(command)`, `exec_path(dir)`,
  `executable_find(program, dir)`, `bare()`; crate-internal `spawn` (the
  pickers), `spawn_pty` and `prepare_pty` (the terminals).
- `PROJECT_ENV_WAIT = 60 s` (the editor's monotonic clock).
- `INSTALL_DIRS` and `exec_path_from(path, home, user)` (R87).
- `Editor::set_process_runner(runner)`, `Editor::set_process_policy(policy)`.
- Held processes (`core/src/procs.rs`): `Editor::start_process(command, principal) ->
  Result<ProcessId, ProcessError>`, `start_process_to(command, principal, sink)`,
  `process_send(process, bytes)`, `process_close_input(process)`, `process_kill(process)`,
  `process_forget(process)`, `process_live(process)`, `processes()`,
  `process_events_waiting()`, `take_process_events() -> Vec<ProcessEvent>`;
  `ProcessEvent::Output { process, stream, text }` and `ProcessEvent::Exit { process, code }`;
  `ProcessId` (`u64`); `ProcessStream` (`Stdout`, `Stderr`); `PROCESS_OUTPUT_HELD = 1 MiB`;
  `process_error(&ProcessError) -> WireError`.

### Protocol (`docs/reference/protocol.md`, version 4 and later)

- Lisp to core: `(process-start (id N) (invoke I-or-()) (program "P") (args ("A" ...))
  (dir "D"-or-()) (env (("NAME" "value") ...)) [(package "NAME")])`, replied `(ok PROCESS-ID)`;
  `(process-send (id N) (process P) (data "TEXT"))`, `(process-close (id N) (process P))`,
  `(process-kill (id N) (process P))`, each replied `(ok #t)`.
- Core to Lisp, notifications: `(process-output (process P) (stream stdout|stderr) (data
  "TEXT"))`, `(process-exit (process P) (code N-or-()))`.

### Control Lisp (`#lang control`, `lisp/runtime/api.rkt`)

- `(start-process program #:args #:directory #:environment #:on-output #:on-exit #:buffer
  #:lines?)` returns the process id.
- `process-send-string`, `process-send-eof`, `kill-process` (Emacs's names, decision 0059),
  which are `api.rkt`'s `process-send`, `process-close-input`, `process-kill`.
- Elisp-lite: `make-process`, `start-process`, `call-process`, `process-send-string` and the
  other process functions of Emacs are unsupported (`lisp/elisp-lite/unsupported.rkt`).

### Commands

- `terminal-run` (effect class `external`, no key by default): arguments `COMMAND-LINE
  [DIRECTORY [BUFFER-NAME]]`, each a string or `nil`.

### Settings

None of this part's own. `terminal-run` uses the terminals' shell and start size
(`spec/platform/terminals.md`).

## 4. Behaviour

### Starting

- **R1.** A `ProcessCommand` is started with `program` as the executable and `args` as its
  arguments, in `dir` (the editor's working directory when `None`), in the editor's
  environment with each `env` pair set in order (a later pair for the same name wins) and
  then each `unset` name removed (an unset wins over a set of the same name). The `PATH` it
  is looked up on and run with is `spec/security/broker.md`'s.
- **R2.** Every child the core starts is started through the choke point, which puts the
  command to its check (`spec/security/broker.md`) before the runner is called, after
  applying the project environment of R3. A refused start MUST NOT call the runner: nothing
  is started.
- **R3.** `spawn_as` (and the pickers' `spawn`) waits for the project environment of the
  command's directory while it is being computed, `PROJECT_ENV_WAIT` (60 s, monotonic) at
  most, and so MUST NOT be called on the editor's thread; for a command that says so
  (`ProcessCommand::without_env_wait`, a git that only reads) it MUST NOT wait either. `spawn_piped`, `spawn_pty` and
  `prepare_pty` MUST NOT wait: a child started while the environment is computed gets the one
  computed before, if any.
- **R4.** A read-only child (`RealProcesses::spawn`) has standard input `/dev/null` and its
  standard output as `Child::output`. Its standard error is read to its end by a thread of its
  own, so a child that fills that pipe never stops; the first `STDERR_LIMIT` (65,536) bytes
  are kept and the rest dropped, and `Exit::stderr` is those bytes decoded as UTF-8 with
  invalid sequences replaced by U+FFFD.
- **R5.** A piped child (`RealProcesses::spawn_piped`) has its standard input, output and
  error each as a pipe in `PipedChild`; `Exit::stderr` is empty for it. Dropping `stdin`
  closes the program's standard input.
- **R6.** A read-only or piped child MUST be started in a new session (`setsid` between fork
  and exec): it leads a new process group whose id is its process id and has no controlling
  terminal, so opening `/dev/tty` fails. Such a child gets `GIT_TERMINAL_PROMPT=0` unless the
  editor's environment has `GIT_TERMINAL_PROMPT` or the command sets or unsets it;
  `SSH_ASKPASS` and `GIT_ASKPASS` are not changed.
- **R7.** A pty child is started on a new pseudo-terminal of the command's `pty` size, or 80
  columns by 24 rows when it names none, each dimension raised to at least 1 cell. Its three
  standard streams are the slave side; it leads a new session whose controlling terminal is
  that terminal. The master side is close-on-exec, so no other child inherits it. Reading
  `PtyChild::output` returns 0 or fails once the program and everything it started have
  closed the terminal.
- **R8.** A runner that does not implement pty or piped children refuses them with
  `Failed` and the message `Cannot run PROGRAM on a terminal here` or `Cannot run PROGRAM with
  pipes here`.
- **R9.** A start the operating system refuses is a `ProcessError` whose kind is `NotFound`
  for a missing program, `Denied` for a permission error and `Failed` otherwise, with the
  message `Cannot run PROGRAM: ERROR`.
- **R10.** `installed(command)` starts nothing and is put to no check. For a program with
  more than one path component it is `Some(true)` exactly when the path names a regular file
  with an execute bit set, a relative path (`./build.sh`) being taken in the command's
  directory (relative to the editor's working directory), as the child would run it. For a name it is whether such a file is in some
  absolute directory of the `PATH` the command would run with (the command's own `PATH`,
  else the editor's; `Some(false)` when the command unsets `PATH`; `None` when there is no
  `PATH` at all). A project environment is not consulted. A runner that cannot tell answers
  `None`.

### Programs on a terminal

- **R11.** `PtyHandle::resize(cols, rows)` sets the terminal's size in cells (each at least
  1); the kernel sends `SIGWINCH` to the terminal's foreground process group.
- **R12.** `PtyHandle::signal(signal)` sends `SIGINT`, `SIGTERM`, `SIGHUP` or `SIGKILL` to the
  terminal's foreground process group (`tcgetpgrp` on the master side), or to the process
  group whose id is the program's process id when that cannot be read.
- **R13.** `PtyHandle::foreground()` is the names of the leader of the terminal's foreground
  process group: the kernel's name for it, then its executable's file name when that differs;
  empty when it cannot be told. Neither is the name it was called by (`argv[0]`, which a
  link or `exec -a` sets): a multi-call program such as Nix's coreutils, called as `sleep`
  or `cat`, is named `coreutils`.

### Killing and ending

- **R14.** `ProcessHandle::kill` returns at once. Killing a child that has ended does
  nothing. For a read-only or piped child it sends `SIGKILL` to the process group the child
  leads (R6) while the child is not yet reaped, then to the child, so that what it started
  and what holds its pipes ends too (`edom_terminal::kill_process_group`, never group 0 or
  1). For a
  pty child it sends `SIGHUP` to the process group whose id is the program's process id, then
  `SIGKILL` to the program. `ProcessHandle::end` also returns at once: for a read-only or
  piped child it sends `SIGTERM` to the group and `SIGKILL` to the group and the child at
  R84's grace if the child has not been reaped by then; any other child is killed as here.
  Bounded runs and watchdogs stop their programs with it ([model
  R86](../packages/model.md#R86)).
- **R15.** `ProcessHandle::wait` blocks until the child has ended and reaps it, without
  holding a lock that `kill` needs. `Exit::code` is the exit status, or `None` when a signal
  ended the child or its status could not be read.
- **R16.** When the last handle of a real child is dropped, the child is killed (as R14) and
  reaped if it has ended: nothing can stop it after that.

### Held processes

- **R17.** `Editor::start_process` starts the command as a piped child (R2, R5) for the
  principal. Process ids are `u64`, the first is 1, each start that succeeds takes the next,
  and an id is never reused within one `Editor`.
- **R18.** When the start is refused with `NotGranted` and the principal is
  `Principal::Lisp { package, .. }`, a question to the owner about the grant `(package,
  process, PROGRAM)` is queued (`spec/security/grants-trust.md`) and the refusal is returned
  unchanged. Nothing is started; the caller may try again once the owner has answered.
- **R19.** Each held process has one writer thread and two reader threads (standard output,
  standard error). The editor's thread MUST NOT read from, write to or wait on a held
  process. `process_send` returns at once; the writer writes the bytes of successive sends
  in order and flushes after each.
- **R20.** A reader reads in pieces of at most 16 KiB and decodes them as UTF-8. Bytes that
  end in an incomplete character (up to 3 bytes) are kept for the next read; once the stream
  ends, what is kept is decoded with invalid sequences replaced by U+FFFD. A character is
  never split between two `Output` events.
- **R21.** The bytes of `Output` events of one process waiting in the inbox (both streams
  together) are counted. A reader that has put a piece in the inbox and finds the count above
  `PROCESS_OUTPUT_HELD` (1 MiB) MUST wait, reading nothing more, until
  `take_process_events` has been called.
- **R22.** When both readers of a process have reached the end of their streams, the last
  of them waits for the child (R15) and puts `Exit { code }` in the inbox. The `Exit` of a
  process follows all its `Output` and nothing follows it. A grandchild that keeps a pipe
  open delays the `Exit` until it closes it.
- **R23.** Each `Output` and `Exit` put in the inbox calls the background waker, if one is
  set, the last piece of a stream after its end included.
- **R24.** `take_process_events` returns every event put in the inbox since the last call, in
  the order they were put there, with consecutive `Output` events of the same process and
  stream joined into one; it releases every waiting reader (R21). A process whose `Exit` it
  returns is forgotten: `process_live` is false for it from then on, and it is not in
  `processes()`.
- **R25.** `process_send(process, bytes)` fails with `unknown-process` (`No process N is
  running`) for an id that was never started or is forgotten; with `process-failed` (`The
  input of process N is closed`) after `process_close_input`; and with `process-failed`
  (`Process N does not read its input any more`) once the writer has stopped because a write
  failed. The send whose write fails is accepted, and it and what follows it are dropped.
- **R26.** `process_close_input(process)` closes the program's standard input once
  everything sent before has been written. Closing it again succeeds and does nothing. It
  fails with `unknown-process` as R25.
- **R27.** `process_kill(process)` kills the child (R14); its `Exit` follows with `code`
  `None`. It fails with `unknown-process` as R25.
- **R28.** `start_process_to(command, principal, sink)` starts a held process whose events
  go to `sink` in order, from its reader threads, and never to the inbox; the waker is not
  called and no output is held back (R21 does not apply). Such a process stays known until
  `process_forget(process)`, which kills it if it still runs.
- **R29.** When the editor is dropped, every held process not yet forgotten is killed.

### The protocol

- **R30.** `process-start` names a program, `args` (default `()`), `dir` (default `()`: the
  editor's working directory), `env` (default `()`) and optionally `package`. An empty
  `program` is refused with `bad-message` (`process-start names no program`). A malformed
  `process-start`, `process-send`, `process-close` or `process-kill` with a usable `id` is
  answered `bad-message`; without one the connection fails with a protocol error. For a
  principal that is not the owner's, `env` may name only the variables of
  [broker](../security/broker.md#R38), and the program may not be `edom-ptyd` or `edom-ctl`
  ([broker](../security/broker.md#R39)); otherwise `process-denied`, nothing asked.
- **R31.** Running a program is effect class `external`. If `invoke` names an invoke that is
  not running, the request is refused with `not-running`; if it names one whose command
  declared a class that does not permit `external`, with `effect-denied` (`COMMAND is
  declared CLASS and may not run a program, which is external`). With `invoke` `()` it is held
  to no class. Either way the start goes to the choke point (R2).
- **R32.** The start is made as the principal `spec/security/principals.md` says for a
  process start (the package that defined the invoke's command; remote control for its
  `eval`; the package the runtime names, if this host knows it, for a hook's run or code
  outside a command), with the invoke's command as `command`, and none for a hook's run or
  no invoke.
- **R33.** A refusal is reported as `process-denied` for `Denied` and `NotGranted`,
  `no-program` for `NotFound` and `process-failed` for `Failed`, with the choke point's
  message. An `effect-denied`, `not-running` or `bad-message` refusal is reported before any
  check.
- **R34.** A `process-start` of remote control's `eval` that is refused while the owner has
  not yet decided the grant `(remote-control, process, PROGRAM)` is not answered at once: it
  waits until the owner decides or the invoke ends. It is then started (and answered with its
  id) if the grant allows it and the invoke still runs, and answered with the original
  refusal otherwise.
- **R35.** The host remembers the processes this connection started. `process-send`,
  `process-close` and `process-kill` name one of them that has not been reported ended, or
  are refused with `unknown-process` (`no process N of this runtime is running`); otherwise
  they do as R25, R26, R27 and are answered `(ok #t)`. `process-send`'s `data` is written as
  its UTF-8 bytes.
- **R36.** At each pump the host takes the process events (R24) and sends, only for its own
  processes, each `Output` as `process-output` messages whose `data` are pieces of at most
  1 MiB (bytes of UTF-8) cut between characters, in order, and each `Exit` as `process-exit`
  with `code` the status or `()`, after which the process is no longer its own. Events of
  processes it did not start are dropped.
- **R37.** When the runtime has died, at the next pump the host kills every process it
  started instead of sending events; so do `restart_lisp` and `reload-init` before the new
  runtime starts. The ends of those processes are not reported.

### The control Lisp

- **R38.** `start-process` sends `process-start` for the invoke of the command that runs, or
  `()` outside a command, with the package that runs (`current-package`); a refusal is raised
  as an error of its kind. Its `on-output` callback is called with the stream (`'stdout` or
  `'stderr`) and the text, its `on-exit` with the status or `#f`. Callbacks run between
  commands, never during one, on a thread outside any command, in the order the events came,
  as the package that started the process, with `#:buffer` (default: the buffer of the
  command that started it, or none outside a command) as the current buffer. Each callback's
  edits are sent as one batch outside any invoke, and so are one undo step. An error a
  callback raises is written to the runtime's standard error (`edom: callback of process N
  failed: MESSAGE`) and does not stop later callbacks.
- **R39.** With `#:lines? #t` and an `on-output`, `on-output` is called once per line of each
  stream, without its line feed (only U+000A ends a line); text after the last line feed of a
  stream is kept until more comes. When the process ends, what is kept of each non-empty
  stream is passed as a last line, then `on-exit` is called. Without `on-output`, `#:lines?`
  does nothing.

### terminal-run

- **R40.** `terminal-run` given no first argument (or `nil`) opens a prompt `Run in terminal:
  ` whose answer runs `terminal-run` with it. Given arguments, each MUST be a string or
  `nil`; another value is refused with `bad-input` (`terminal-run takes strings, not
  VALUE`).
- **R41.** A command line that is empty or only whitespace is refused with `terminal-error`
  (`terminal-run needs a command line`). An empty or missing BUFFER-NAME is
  `*terminal-run*`.
- **R42.** If a terminal of the current workspace that was started with the base name
  BUFFER-NAME has a program that has not exited, `terminal-run` shows it, says `BUFFER-NAME is
  still running`, and starts nothing.
- **R43.** The directory is DIRECTORY, with `~` expanded, relative to the current buffer's
  default directory, or that directory when DIRECTORY is empty or missing. If it is not
  trusted, `terminal-run` starts nothing and fails with `not-trusted` (`DIR is not trusted, so
  terminal-run does not run there (M-x trust-directory)`, DIR abbreviated); a question about
  trusting it, with the reason ``terminal-run would run `COMMAND-LINE' there``, is queued unless
  the owner declined it before. A directory that is not absolute is not trusted and is not
  asked about.
- **R44.** The program is the terminals' shell (`spec/platform/terminals.md`) with the
  arguments `-l`, `-c`, COMMAND-LINE, in the directory, on a pty of the terminals' start size,
  with `TERM=xterm-256color`, `COLORTERM=truecolor`, `TERM_PROGRAM=edom`, `LANG` (the editor's
  when set and not empty, else `en_US.UTF-8`) and `EDOM_TERMINAL` (the new terminal's serial
  number), and the edit server's variables when it gives them
  (`spec/platform/remote-control.md`). It runs code from the directory (`runs_code_from`), and
  is started as `Principal::Core("terminal")` through the choke point, in this process or in
  the daemon of terminal sessions when that is on (`spec/platform/terminals.md`).
- **R45.** The buffer is named BUFFER-NAME, or BUFFER-NAME`<N>` with the least N from 2 that no
  buffer has; it is shown in the selected window and becomes current.
- **R46.** When the program exits, the buffer stays, whatever the terminals'
  kill-on-exit says, with `\n\nProcess exited with code N` (or `\n\nProcess was killed`)
  added at its end, and the echo area says `NAME: the program has exited`. A later
  `terminal-run` with the same BUFFER-NAME starts a new program.
- **R47.** A start that the choke point or the system refuses fails with `terminal-error`
  and the refusal's message, whatever the refusal's kind (`NotGranted`, `Denied`, the code
  hold, `NotFound`), as every terminal's start does (`spec/platform/terminals.md#R12`); the
  message tells a missing shell from a refusal.

### Settled details

- **R48.** With `#:lines? #t`, the text kept at the end (R39) is passed standard output's
  first, then standard error's.
- **R49.** A runtime only ever sees the host's `unknown-process` message (R35), since the
  host checks a process is its own before the core does; the core's (R25) is what a native
  caller sees.

### Bounds

- **R50.** A start has no size limit of its own: a Lisp start is bounded by the protocol's
  frame (16 MiB). A program, argument, variable name or value holding a NUL byte fails the
  start with `Failed` (`Cannot run PROGRAM: ERROR`) and nothing runs; arguments and
  environment together longer than the system's `ARG_MAX` (`sysctl kern.argmax`, 1,048,576
  bytes on macOS) fail with `Failed` (`E2BIG`). Nothing is truncated or dropped to fit.
- **R51.** For a non-owner principal (broker R38) each name in `env` and `unset` is
  compared whole against the allowed list, so a name holding `=` (`LANG=x`, which the
  system would read as `LANG` set to `x=...`), a NUL or an empty name is refused as R30
  says, never passed on.
- **R52.** The bytes sent to one held process and not yet written by its writer (R19) MUST
  be at most 16 MiB. A `process_send` that would go past it fails with `process-failed`
  (`Process N has 16 MiB of input waiting`) and queues nothing; later sends succeed once
  the writer has caught up. (Limit set by this hardening; D2.)
- **R53.** A non-owner Lisp principal (broker R38: a fetched or guarded package, remote
  control's `eval`) MUST hold at most 64 live processes (started and not reported ended,
  R24) at once. A start past it fails with `process-failed` (`PACKAGE already runs 64
  programs`) before the choke point: no grant is taken, nothing is asked. The owner's
  packages and the core's features are not counted.
- **R54.** The host MUST NOT take process events (R24) while its connection's outbox holds
  more than its high-water mark (1 MiB, `OUTBOX_HIGH_WATER`): the readers then stay held
  (R21), so a runtime that reads slowly holds at most, per process, `PROCESS_OUTPUT_HELD`
  plus one piece per reader in the inbox, and 1 MiB in the outbox for all of them. (D4.)
- **R55.** `start_process_to` (R28) is not reachable from the protocol, from `edom_api`'s
  package groups for a Lisp principal, or for a principal other than `Principal::Core`;
  its sink is unbounded, so the feature MUST read the sink on a thread of its own as fast as
  the events come (evil-ex's `:!`, Agda's front end).
- **R56.** A refused start of a non-owner principal queues at most one question per
  `(package, process, PROGRAM)` per session (R18; a declined or pending one is not queued
  again), and at most 8 process questions per package waiting at once; past that the start
  is refused as `NotGranted` and nothing is queued. (Limit set by this hardening; D5.)

### Partial starts and errors

- **R57.** A start the choke point refuses, or the runner fails, takes no process id,
  leaves nothing in `processes()` and puts no event in the inbox. A `once` grant the check
  took for it stays used (R67).
- **R58.** When the runner has started the child but a thread of R19 cannot be started, the
  child MUST be killed (R14), `Failed` (`Cannot start a thread for PROGRAM: ERROR`) is
  returned, no process id is taken, and no event for the child reaches the inbox or a sink.
- **R59.** Every message that shows a program, argument or variable a non-owner principal
  chose (the refusals of R2, R9, R30, the question of R18, the echo area after it) MUST
  show it as `shown_name(TEXT, 200)` (SEC-0101: no control or format characters, at most
  200 characters). (D7.)

### Killing, reaping and cancelling

- **R60.** A kill or signal (R12, R14, R16, R27, R29, R37) MUST NOT be sent to the process
  id, or the process group of that id, of a child that has been reaped: the id may by then
  be another program's. For a read-only or piped child the test for "not reaped" and the
  group kill are made under the lock `wait` reaps under, so no reap falls between them.
  Group 0 and group 1 are never signalled. (D8 for pty children.)
- **R61.** A descendant that left the child's process group (`setsid`, `setpgid`, a
  shell's job control on a pty) is not reached by R14. If it keeps the child's standard
  output or error open, the `Exit` of a held process waits until it closes them (R22), and
  the process counts as live (R53) until then.
- **R62.** Every real child MUST be reaped within 1 s of its end, whether or not anything
  waits for it: by its reader (R22), by `wait`, or, when the last handle is dropped
  before it has died (R16), by a reaper that waits for it off the editor's thread. No
  child the core started stays a zombie. (D9.)
- **R63.** `process_kill` of a live process succeeds every time until its `Exit` is taken,
  and only one `Exit` follows. Its `code` is `None` when the kill ended the child, or the
  child's status when it had ended before the kill.
- **R64.** Cancelling an invoke, or its deadline passing, does not kill the processes it
  started: they are the runtime's until they end, the runtime goes (R37), or Lisp kills
  them. A start held under R34 whose invoke ends first is answered with its original
  refusal and nothing is started, even if the owner allows the grant afterwards (the grant
  then holds for the next start).
- **R65.** Checks are made at the start only. Revoking a grant, untrusting a directory,
  setting the code hold (broker R11) or disabling the package that started it does not stop
  a child already running; the owner stops it with `kill-process` or by killing its buffer.

### Between the check and the start

- **R66.** The check (R2) and the start see the same command: the project environment is
  applied before the check (broker R12), and nothing changes the command between the check
  and the runner.
- **R67.** A `once` process grant is used by the check that passes on it (broker R11 step
  3, or step 4 for the on-behalf principal): exactly one start passes on one `once`, even
  when a later step refuses it or the runner then fails (SEC-0112).
- **R68.** When a command runs code from a directory (`runs_code_from(DIR)`), the child
  MUST be started in the directory as the trust check resolved it, so that a link changed
  between the check and `exec` cannot move the run into an untrusted directory. (D10.)
- **R69.** A grant and a feature's list name a program by its string (broker R11); what
  runs is what that string names on the child's `PATH` (R71) when it is executed. edom does
  not pin the file: replacing the file at a granted path, or putting a program of that
  name earlier in a directory on the owner's `PATH`, changes what runs. A guarded package
  cannot do either only because its Racket guard keeps it out of those directories
  (in-process, SEC-0070; the sandbox of SEC-0108 is the OS boundary still to come).
- **R70.** A core feature's list matches the program's file name as well as the whole
  string (`grants.rs` `check_process`), so `/x/rg` passes as `rg` for `pickers`. Every core
  feature MUST therefore take the program it runs from a fixed name or the owner's
  settings, never from a project's files, a page, a terminal's output or a server's reply.

### Environment

- **R71.** Whichever way a child starts (R4, R5, R7, or a terminal in the daemon of
  terminal sessions), the `PATH` it gets and is looked up on MUST hold no relative entry
  (`.`, `bin`, an empty one) (SEC-0004, broker R14), and its environment MUST be the
  editor's, then the project's changes, then the command's `env`, then its `unset` (R1).
  A variable whose name or value is not UTF-8 is passed unchanged. (D11 for the daemon.)
- **R72.** A non-owner principal's program runs in the owner's environment (broker R38,
  SEC-0110): it changes no variable but the allowed ones, and so cannot choose the `PATH` it
  is looked up on, a library to load (`DYLD_*`), a configuration file or a home directory.
- **R73.** edom's tokens (the edit server's, the terminal daemon's, remote control's) are
  never in the editor's own environment: only a terminal's shell gets `EDOM_EDIT_TOKEN`
  (`spec/platform/terminals.md`), so no other child inherits one.
- **R74.** A non-owner principal never runs `edom-ptyd` or `edom-ctl`, by name or by path,
  granted or not (broker R39, SEC-0113); nothing is asked.
- **R75.** A Lisp `process-start` with a `dir` of a non-owner principal MUST be marked
  `runs_code_from(dir)`, so it is refused in a directory the owner has not trusted and while
  the code hold is set: a granted `git`, `make` or `cargo` run in a cloned repository runs
  that repository's code. (D12.)

### Hardening, second pass (2026-11-21)

- **R76.** *A process is its starter's.* `process-send`, `process-close` and `process-kill`
  from the Lisp runtime MUST be refused with `unknown-process` (the message of R35) unless
  the principal they are made for (as R32 determines it for a start: the invoke's command's
  package, remote control for its `eval`, the package the runtime names) is the principal
  the process was started for. One runtime hosts the owner's init, every guarded package
  and remote control's `eval`, so "a process of this runtime" (R35) is not a bound: a
  guarded package that writes to the standard input of a shell or REPL the owner's Lisp (or
  an Elisp package's `make-process`) started runs commands as the owner without any process
  grant. The Racket side MUST make the same check before it sends the request, so that the
  core's check is the second of two. Process ids are counted from 1 and are not secret.
  (D16)
- **R77.** *Events go to the starter only.* A process's `process-output` and
  `process-exit` MUST be run only by the callbacks its starter gave (`client.rkt`'s table,
  keyed by id), and no Lisp function MUST list the processes of another principal or give
  their buffers (`client-processes-running` is internal to the runtime).

### Hardening, third pass (2026-11-22): descriptors and the system's limits

- **R78.** *edom has the descriptors it needs.* An app that launchd starts gets a soft
  limit of 256 open files (`launchctl limit maxfiles`); a held process takes three in the
  editor (its pipes), a pty one or two, a language server three, a remote connection three,
  a listener and each of its connections one. The app MUST raise its soft
  `RLIMIT_NOFILE` at start to the smaller of the hard limit and `OPEN_MAX` (10,240), and
  say once in `*Messages*` when it cannot raise it past 1,024. A child MAY be given the
  soft limit edom started with. (D18.)
- **R79.** *Programs leave room for files.* A start of any principal's program (R2), a
  pty and a remote connection MUST fail with `process-failed` (`edom has too many open
  files to start PROGRAM: kill a process (list-processes) or close a terminal`) when fewer
  than 64 descriptors would be left below the soft limit, before anything is created, so
  that saving, auto-saving, the session file and a visit still find descriptors. R53's 64
  processes of a guarded package hold 192 descriptors; under a 256 limit they alone would
  make every save of the owner's fail with `Too many open files`. (D18.)
- **R80.** *A process that ran out of descriptors says so.* A start that fails with
  `EMFILE` or `ENFILE` (pipes, the pty, `posix_spawn`) MUST fail with R79's message, not
  the system's text alone, and MUST leave nothing half made (R58).
- **R81.** *App Nap does not hold programs back.* While a program's output is being read
  for a buffer or a sink (R19, R21), a terminal is attached, or a remote connection
  carries requests, the app SHOULD hold an `NSProcessInfo` activity
  (`NSActivityUserInitiatedAllowingIdleSystemSleep`) so that App Nap, when every frame is
  hidden or occluded, does not throttle the reader threads until the program blocks on a
  full pipe and a build or a language server stalls. Nothing in the workspace holds one
  today (no `beginActivity`). (D19.)

### Hardening, fourth pass (2026-11-22): the locale and quitting

- **R82.** *Every program gets a UTF-8 locale.* An app opened from the Finder or the Dock
  has no `LANG` and no `LC_*`. When the editor's environment sets none of `LC_ALL`,
  `LC_CTYPE` and `LANG`, every child started through R4, R5 and R7 MUST be given
  `LANG=en_US.UTF-8`, as a terminal's shell is (`spec/platform/terminals.md`'s
  `terminal_lang`), before the project's changes and the command's `env` (R71), which may
  change it. Without it a program that takes its text encoding from the locale reads and
  writes as US-ASCII: a GHC-built program such as Agda or haskell-language-server that does
  not set its own encoding may stop with `invalid argument (cannot encode character)` on
  the first `→` it prints, and git quotes and mangles non-ASCII text it writes for people.
  The GNU Emacs app sets `LANG` at start for the same reason. A variable the owner set is
  never changed. (D20.)
- **R83.** *Quitting asks about programs that change something.* Before edom quits or
  restarts (`spec/shell/app.md`), it MUST ask, once, when a program started for a command
  of effect class `external` (a version control job, a `compile`, a `terminal-run` with
  output to a buffer, a guarded package's `process-start`) is still running:
  `N programs are running (NAME, ...); kill them and quit? (yes or no) `, as Emacs's
  `confirm-kill-processes` asks. A no keeps edom running and the programs with it.
  Language servers, Agda's session, `envrc`'s `direnv` and other programs a package keeps
  only to answer it are not counted: they are ended without a question (R84). A quit the
  system forces (logging out, `SIGTERM` handled as the shell's R107 says) asks too, through
  the same question; a second quit request while it is open answers yes. (D21.)
- **R84.** *Programs end the way they would end in a terminal.* At quit, and when the last
  handle of a running child is dropped (R16, R62), the core MUST send `SIGTERM` to the
  process group the child leads, then `SIGKILL` to the group and the child if it has not
  ended within 2 s (the editor's monotonic clock), off the editor's thread, so that a git
  step can remove its `index.lock` and a build can stop its own children. Quitting MUST
  wait for these ends at most 2 s in all, whatever the number of programs. A `SIGKILL`
  first, as today, leaves `.git/index.lock` behind when a commit, a rebase step or a fetch
  is killed: every git command after the restart then fails with `Another git process
  seems to be running` until the owner removes the file by hand. `ProcessHandle::kill`
  (R14), which a command asks for by name, keeps its `SIGKILL`. (D21.)

Fifth pass (2026-11-22):

- **R85.** *The group ends with its leader.* R84's `SIGKILL` after the grace MUST go to
  the child's process group whether or not the child itself has ended: a member of the
  group that ignores `SIGTERM` (a build's worker, an `ssh` a `git fetch` started, a
  language server's helper) MUST be killed at the grace's end even when the leader ended
  at the `SIGTERM`. The group id MUST be one no other process can hold by then: the
  leader MUST NOT be reaped (waited for) until the group has been killed, so that its id,
  which is the group's, is not reused in between. (D22.)

- **R86.** *A program on a host is killed as one here.* A program on a host that the editor
  kills MUST end on the host, its group with it, within `HANGUP_GRACE` + 1 s of the kill
  while the link lives, whatever it does with its input, and its group MUST be killed even
  when its leader has already ended, as R85 holds here ([remote-files
  R179, R180](remote-files.md#R179)).

### Finding a program (2026-11-30, decision 0195)

- **R87.** *exec-path.* `ProcessAccess::exec_path(dir)` (Emacs's `exec-path`) MUST be the
  absolute entries, in order and each once, of the `PATH` a program started in `dir` now
  would get (the project environment computed before for `dir`, when it sets `PATH`, with
  no wait; an unset `PATH` there gives none of it; else the editor's own), then
  `INSTALL_DIRS` (`/run/current-system/sw/bin`, `/etc/profiles/per-user/$USER/bin`,
  `~/.nix-profile/bin`, `/nix/var/nix/profiles/default/bin`, `/opt/homebrew/bin`,
  `/usr/local/bin`, `~/.cargo/bin`, `~` the editor's `HOME`, `$USER` its `USER`, an entry
  left out when either is missing). Without `dir` the editor's `PATH` alone stands first.
  A `dir` on a host gives none. `executable_find(program, dir)` (Emacs's
  `executable-find`) MUST answer the first `D/program`, D in that order, that is a regular
  file (links followed) with an execute bit set, as an absolute path, or `None`; a
  `program` that is empty, `.`, `..` or holds a `/` or NUL MUST find nothing. Neither runs
  anything or is put to a check: finding a program is not running it, and a start of what
  it found MUST pass `check` (R2) as any start does. A start by name still looks on `PATH`
  only (R1); a package that wants what `executable_find` found after `PATH` runs it by the
  path answered.

## 5. State and persistence

In memory: the held processes (id to writer channel and handle), the inbox (events and the
waiting byte count per process), the next process id; per Lisp connection, the set of its
processes and the held starts of R34; per runtime, the callbacks of each process it started.
Each is bounded: the inbox by R21 and R54, a writer's queue by R52, the processes of a
non-owner principal by R53, its questions by R56, the held starts by the invokes live (one
start waits per `process-start` of a running `eval`).

A held process moves through these states, and no other:
`started` (in `processes()`, threads running) → `input closed` (optional, R26) →
`ended` (both streams at their end and the child reaped, `Exit` in the inbox) → `forgotten`
(the `Exit` taken, R24, or `process_forget`, R28). `process_kill` is allowed in every state
before `forgotten` (R63); `process_send` only in `started` (R25).
Nothing is written to disk. Processes do not survive the editor; a terminal's program in the
daemon of terminal sessions does (`spec/platform/terminals.md`).

## 6. Errors

| Kind | Message | When |
| --- | --- | --- |
| `NotFound` / `no-program` | `Cannot run PROGRAM: ERROR` | R9 |
| `Denied` / `process-denied` | the check's message, or `Cannot run PROGRAM: ERROR` | R2, R9, R33 |
| `NotGranted` / `process-denied` | `PRINCIPAL may not run PROGRAM ...` (`spec/security/grants-trust.md`) | R18, R33 |
| `Failed` / `process-failed` | `Cannot run PROGRAM: ERROR`; `Cannot run PROGRAM on a terminal here`; `Cannot run PROGRAM with pipes here`; `Cannot start a thread for PROGRAM: ERROR` | R8, R9, R17 |
| `unknown-process` | `No process N is running` (core); `no process N of this runtime is running` (host) | R25, R35 |
| `process-failed` | `The input of process N is closed`; `Process N does not read its input any more` | R25 |
| `effect-denied` | `COMMAND is declared CLASS and may not run a program, which is external` | R31 |
| `not-running` | `process-start for invoke N, which is not running` | R31 |
| `bad-message` | `process-start names no program`; `malformed TAG: REASON` | R30 |
| `bad-input` | `terminal-run takes strings, not VALUE` | R40 |
| `terminal-error` | `terminal-run needs a command line`; the choke point's message | R41, R47 |
| `not-trusted` | `DIR is not trusted, so terminal-run does not run there (M-x trust-directory)` | R43 |
| `Failed` / `process-failed` | `Cannot run PROGRAM: ERROR` for a NUL byte or `E2BIG` | R50 |
| `process-failed` | `Process N has 16 MiB of input waiting` | R52 |
| `process-failed` | `PACKAGE already runs 64 programs` | R53 (D3: not yet raised) |
| `NotGranted` / `process-denied` | as R18, with no question queued | R56 (D5: not yet raised) |
| `Denied` / `process-denied` | `P may not set NAME for PROGRAM: ...`; `P may not run edom-ptyd: ...` | R51, R72, R74 |
| `Denied` / `process-denied` | `DIR is not trusted: PROGRAM would run code from it (trust-directory)` for a Lisp start | R75 |

## 7. Security

- Every child acts outside the tree and so is effect class `external`; it reads and writes
  files without passing the file broker, so the check at the choke point is the only gate
  (`spec/security/broker.md`).
- A child runs with the operating system's rights of the edom process, as the user. Within
  edom each start names a principal: `Principal::Core(FEATURE)` for a core feature (among
  them `pickers`, `terminal`, `lsp`, `vc`, `helia`, `agda`, `evil-ex`, `direnv`, `browse`,
  `blocker`, `caffeinate`, `input-method`), or `Principal::Lisp { package, command }` for a
  Lisp package (remote control's `eval` as `remote-control`). How the principal is decided
  is `spec/security/principals.md`; what each may run is `spec/security/grants-trust.md`.
- Untrusted input reaching this part: what children print (bounded in memory by R21,
  decoded without failing by R20), what the Lisp runtime sends (bounded by the protocol's
  frame limit, 16 MiB), and `terminal-run`'s command line, which runs only in a trusted
  directory (R43) and under the code hold (`spec/security/broker.md`).
- Children without a pty cannot prompt on the terminal edom was started from (R6).
- A child is killed when the last handle to it goes (R16), when its runtime goes (R37) and
  when the editor goes (R29); what it moved out of its process group is not (R61).

### What each attacker can reach through this part

- **A guarded package** (or remote control's `eval`): starts only programs the owner
  granted it by a typed key (R18, grants-trust), by the exact string it names (R69), in the
  owner's environment (R72), never edom's own relays (R74), at most 64 at once (R53, D3),
  and, once R75 holds, only in trusted directories. It writes to the child's standard input
  and reads what it prints. Enforced at `Editor::start_process` (R72, R74) and the choke
  point (R2, R67). That it cannot plant a program on the owner's `PATH`, or replace a granted
  file, is held only by its in-process Racket guard (R69). Tests:
  `core/tests/grants.rs::a_guarded_package_runs_its_programs_in_the_owners_environment`,
  `::a_guarded_package_never_runs_edoms_own_relays`, `::once_is_one_start_and_no_is_not_asked_again`,
  `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it`.
- **A native command run for a guarded principal** (`terminal-run`, `:!`, a build): the
  program needs the principal's own process grant too (broker R11 step 4, SEC-0091). Test:
  `core/tests/principals.rs::programs_need_a_process_grant_whichever_feature_starts_them`.
- **A spawned program** (language server, git, a package's program): runs as the user
  with no edom check on what it does (the grant to run it is a grant of the user's account);
  edom bounds only what comes back: output held at 1 MiB per process (R21, R54), standard
  error of a read-only child at 64 KiB (R4), decoding that never fails (R20). It cannot
  prompt on edom's terminal (R6) and is killed with its group (R14), but escapes by leaving
  the group (R61).
- **A malicious file or repository**: its code runs only through a program marked
  `runs_code_from` in a trusted directory (broker R11), never while the code hold is set,
  never through a relative `PATH` entry (R71); not yet for a Lisp start (R75, D12).
- **Another local process of the same user**: can change links under a trusted directory
  between the check and the start (R68, D10), replace programs on the owner's `PATH` (R69),
  and signal or `ptrace` children; out of scope (threat model), narrowed only by R68.

### Past findings and the rules that rule them out

| Finding | Rule (general form) |
| --- | --- |
| F-20, PROC-0005/0006: a child waiting for a passphrase on edom's terminal | R6 |
| F-04, P-16, SEC-0069: a start without a check | R2, R66 |
| SEC-0004: a program found through a relative `PATH` entry | R71 |
| SEC-0091: a native feature's program started while a package acts | broker R11 step 4; §7 above |
| SEC-0104, round 3 H2: project code run after remote control's `open` | broker R11 step 1, R65 |
| SEC-0110: a package-chosen `PATH` or `DYLD_*` | R51, R72 |
| SEC-0112: a `once` lasting a session | R67 |
| SEC-0113: a package running `edom-ptyd`'s relay | R74 |
| Process-group kill (spec-found): a grandchild holding the pipe | R14, R60, R61 |
| SEC-0081 (C1): a callback's raised value printed as the owner | R38 (the message is `raised-text` of the value rebuilt under the package's guard) |
| F-03, SEC-0001: project code run without trust | broker R11 step 2, R68, R75 |

## 8. Performance

- Starting, killing, `process_send`, `process_close_input` and `take_process_events` MUST
  NOT block the editor's thread on a child; a 4 MiB `process_send` to a child that reads
  slowly returns in under 500 ms (`core/tests/process.rs::real_cat_echoes_what_it_is_sent_and_exits_when_its_input_closes`).
- The output of one held process waiting to be taken is at most `PROCESS_OUTPUT_HELD` plus
  one piece per reader (16 KiB and 3 bytes each); the test allows 64 KiB above the limit
  (`core/tests/process.rs::a_process_that_prints_more_than_is_taken_is_held_back`).
- Memory per held process: thread stacks of 64 KiB (writer) and 128 KiB (each reader); per
  read-only child, a 64 KiB stack for the standard-error thread and at most 64 KiB of
  standard error. No test measures these.
- `wait` polls with a pause of 200 µs doubling to at most 20 ms. No test measures it.
- On the editor's thread a start costs the choke point's check (no blocking, broker R11),
  one `fork`/`exec` and three thread creations; `take_process_events` is linear in the
  events taken, at most `PROCESS_OUTPUT_HELD` plus two pieces of text per process (R21,
  R54). No test measures either.
- `installed` (R10) makes one `stat` per `PATH` entry on the caller's thread; an entry on
  a hung network file system holds that thread. No test measures it.
- `executable_find` (R87) likewise makes one `stat` per exec-path entry, and asks the project
  environment provider for what it has (no wait). No test measures it.
- A killed child's end is reported within 5 s (held process) or 10 s (read-only child)
  (`core/tests/process.rs::real_programs_get_their_directory_environment_and_status`,
  `core/src/process.rs::tests::real_programs_run_print_fail_and_die`).

## 9. Conformance

| Rule | Test |
| --- | --- |
| R1 | `core/tests/process.rs::real_programs_get_their_directory_environment_and_status` (dir, env); `core/src/process.rs::tests::real_children_lead_their_own_session_and_git_does_not_prompt` (unset); `core/src/process.rs::tests::an_unset_path_wins_over_a_set_one_with_relative_entries` (set-then-unset of `PATH`); order of repeated pairs unchecked |
| R2 | `core/tests/process.rs::the_capability_check_sees_every_start_and_can_refuse` |
| R3 | edom-envrc's a_reader_off_the_editors_thread_waits_for_the_environment, edom-envrc's a_child_started_while_the_environment_is_computed_does_not_wait |
| R4 | `core/src/process.rs::tests::real_programs_run_print_fail_and_die`; the 65,536-byte limit unchecked |
| R5 | `core/tests/process.rs::real_cat_echoes_what_it_is_sent_and_exits_when_its_input_closes` |
| R6 | `core/src/process.rs::tests::real_children_lead_their_own_session_and_git_does_not_prompt` |
| R7 | `terminal/tests/pty.rs::the_program_sees_a_terminal_of_the_given_size_as_its_controlling_terminal`, `terminal/tests/pty.rs::a_programs_output_reaches_the_terminal_state`; the 80 by 24 default and the minimum of 1 unchecked |
| R8 | unchecked |
| R9 | `core/src/process.rs::tests::real_programs_run_print_fail_and_die` (`NotFound`); `Denied` and the message unchecked |
| R10 | edom-lsp's no_trust_question_for_a_server_that_is_not_installed (through `MemProcesses`); `core/src/process.rs::tests::installed_looks_where_the_program_would_run` |
| R11 | `terminal/tests/pty.rs::a_resize_reaches_the_program` |
| R12 | unchecked |
| R13 | `terminal/tests/pty.rs::the_foreground_program_is_named_by_the_kernel` |
| R14 | `core/src/process.rs::tests::killing_a_held_program_ends_its_output` (once only), `core/src/process.rs::tests::real_programs_run_print_fail_and_die`, `core/tests/process.rs::real_programs_get_their_directory_environment_and_status` (a shell's own `sleep` holding the pipe); the pty's `SIGHUP` to the group unchecked |
| R15 | `core/tests/process.rs::real_programs_get_their_directory_environment_and_status` |
| R16 | unchecked |
| R17 | `core/tests/process.rs::process_ids_start_at_one_and_are_never_reused` |
| R18 | `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it` |
| R19 | `core/tests/process.rs::a_scripted_program_is_written_to_and_answers_on_both_streams`, `core/tests/process.rs::real_cat_echoes_what_it_is_sent_and_exits_when_its_input_closes` |
| R20 | `core/src/procs.rs::tests::characters_cut_off_at_the_end_are_kept_back`, `core/tests/process.rs::a_scripted_program_is_written_to_and_answers_on_both_streams`, `core/tests/process.rs::the_last_piece_of_a_stream_wakes_the_editor_and_a_cut_character_is_replaced` |
| R21 | `core/tests/process.rs::a_process_that_prints_more_than_is_taken_is_held_back` |
| R22 | `core/tests/process.rs::a_scripted_program_is_written_to_and_answers_on_both_streams`; the grandchild case unchecked |
| R23 | `core/tests/process.rs::a_scripted_program_is_written_to_and_answers_on_both_streams` (the waker is called), `core/tests/process.rs::the_last_piece_of_a_stream_wakes_the_editor_and_a_cut_character_is_replaced` (the last piece) |
| R24 | `core/tests/process.rs::a_scripted_program_is_written_to_and_answers_on_both_streams` |
| R25 | `core/tests/process.rs::a_scripted_program_is_written_to_and_answers_on_both_streams` (`unknown-process`), `core/tests/process.rs::sends_fail_once_the_input_is_closed_or_the_program_stopped_reading` (both `process-failed` cases) |
| R26 | `core/tests/process.rs::a_scripted_program_is_written_to_and_answers_on_both_streams`, `core/tests/process.rs::sends_fail_once_the_input_is_closed_or_the_program_stopped_reading` (closing twice) |
| R27 | `core/tests/process.rs::killing_ends_a_process_with_no_status_and_missing_programs_are_reported` |
| R28 | `core/tests/evil_ex.rs::bang_runs_a_shell_command_only_in_a_trusted_directory` (indirectly); `process_forget` unchecked |
| R29 | unchecked |
| R30 | `protocol/src/message/properties.rs::the_cross_language_corpus_is_current_and_decodes` and `lisp/runtime/tests/corpus-test.rkt` (the samples `lisp-007-process-start.sexp`, `lisp-008-process-start.sexp`: fields and defaults); `core/tests/grants.rs::a_guarded_package_runs_its_programs_in_the_owners_environment`, `::a_guarded_package_never_runs_edoms_own_relays` (a guarded principal's `env` and program); the empty program and malformed messages unchecked |
| R31 | `tests/integration/tests/processes.rs::a_command_that_is_not_external_cannot_start_a_program`; `not-running` unchecked |
| R32 | `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it` (the defining package), `tests/integration/tests/remote_control.rs::eval_runs_as_the_principal_under_its_grants_and_is_undone` (remote control); hook runs unchecked here |
| R33 | `core/tests/process.rs::killing_ends_a_process_with_no_status_and_missing_programs_are_reported` (`no-program`), `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it` (`process-denied`) |
| R34 | `tests/integration/tests/remote_control.rs::eval_runs_as_the_principal_under_its_grants_and_is_undone` |
| R35 | `lisp/runtime/tests/process-test.rkt` "a command that is not external may not start a program; unknown programs and processes fail" (against the runtime's mock core, not the host); the host's own check unchecked |
| R36 | `tests/integration/tests/processes.rs::a_lisp_package_runs_cat_and_its_output_lands_in_the_buffer`; the 1 MiB pieces unchecked |
| R37 | unchecked |
| R38 | `lisp/runtime/tests/process-test.rkt` "a command starts cat, writes to it, and the callbacks insert what it printed", `tests/integration/tests/processes.rs::a_lisp_package_runs_cat_and_its_output_lands_in_the_buffer` (one undo step); a failing callback unchecked |
| R39 | `lisp/runtime/tests/process-test.rkt` "line mode hands over whole lines, and a kill ends with no status" |
| R40 | `core/tests/terminal_run.rs::without_arguments_it_reads_the_command_line`; `bad-input` unchecked |
| R41 | `core/tests/terminal_run.rs::an_empty_command_line_and_a_refused_start_are_terminal_errors` (the empty command line; the default buffer name unchecked) |
| R42 | `core/tests/terminal_run.rs::the_command_runs_on_a_terminal_in_the_directory_and_takes_the_password_there` |
| R43 | `core/tests/terminal_run.rs::an_untrusted_directory_runs_nothing_and_the_user_is_asked`; `~` expansion by `the_command_runs_on_a_terminal_in_the_directory_and_takes_the_password_there`; a relative directory unchecked |
| R44 | `core/tests/terminal_run.rs::the_command_runs_on_a_terminal_in_the_directory_and_takes_the_password_there` (program, arguments, directory, `code_from`); the variables unchecked here |
| R45 | `core/tests/terminal_run.rs::the_command_runs_on_a_terminal_in_the_directory_and_takes_the_password_there` (name, current); the `<N>` suffix unchecked |
| R46 | `core/tests/terminal_run.rs::the_command_runs_on_a_terminal_in_the_directory_and_takes_the_password_there` (stays, runs again); the exit line by `core/tests/terminal.rs::an_exited_program_says_so_and_the_buffer_stays_until_killed` for a plain terminal |
| R47 | `core/tests/terminal_run.rs::an_empty_command_line_and_a_refused_start_are_terminal_errors` (a `Denied` refusal) |
| R48 | `lisp/runtime/tests/process-test.rkt` "line mode passes standard output's last line before standard error's" |
| R49 | `lisp/runtime/tests/process-test.rkt` "a command that is not external may not start a program; unknown programs and processes fail" (the kind, against the mock core, which answers with the host's message) |

| R50 | unchecked |
| R51 | `core/tests/grants.rs::a_guarded_package_runs_its_programs_in_the_owners_environment` (whole names: `PATH`, `DYLD_*`, `PYTHONPATH`); a name holding `=` unchecked |
| R52 | `core/tests/process.rs::the_input_waiting_for_a_process_is_bounded` (one send past the bound; sends that pile up behind a child that does not read unchecked) |
| R53 | `core/tests/process.rs::a_guarded_package_holds_at_most_64_programs` |
| R54 | unchecked (a runtime that stops reading is not set up in a test) |
| R55 | unchecked |
| R56 | `core/tests/grants.rs::once_is_one_start_and_no_is_not_asked_again` (not asked again after `no`); the cap of 8 unchecked (D5) |
| R57 | edom-lsp's a_core_feature_runs_only_its_own_programs (nothing started, nothing asked); the id not taken unchecked |
| R58 | unchecked (a thread that cannot start is not made to happen in a test) |
| R59 | unchecked (D7) |
| R60 | unchecked (D8) |
| R61 | unchecked |
| R62 | unchecked (the reaper of `RealHandle::drop` needs a real child that outlives its kill) |
| R63 | `core/tests/process.rs::killing_ends_a_process_with_no_status_and_missing_programs_are_reported` (one kill); a second kill and a kill after the end unchecked |
| R64 | unchecked |
| R65 | unchecked |
| R66 | `core/tests/process.rs::the_capability_check_sees_every_start_and_can_refuse` |
| R67 | `core/tests/grants.rs::once_is_one_start_and_no_is_not_asked_again` (one start); a `once` used by a start that then fails unchecked |
| R68 | `core/tests/grants.rs::a_program_that_runs_a_directorys_code_starts_where_trust_resolved_it` |
| R69 | unchecked |
| R70 | edom-lsp's a_core_feature_runs_only_its_own_programs (a listed name, a path in a setting); the file-name match unchecked |
| R71 | `core/src/process.rs::tests::relative_path_entries_are_left_out`; the pty and the daemon unchecked (D11) |
| R72 | `core/tests/grants.rs::a_guarded_package_runs_its_programs_in_the_owners_environment` |
| R73 | unchecked |
| R74 | `core/tests/grants.rs::a_guarded_package_never_runs_edoms_own_relays` |
| R75 | `lisp-host/src/boundary_tests.rs::a_program_started_with_no_directory_runs_only_where_the_owner_trusts` (seen failing first: started in an untrusted working directory) |
| R76 | `lisp-host/src/host.rs::principal_tests::a_guarded_package_reaches_only_the_processes_it_started`, `lisp/runtime/tests/process-test.rkt::"a guarded package may not write to, close or kill the owner's process"` |
| R77 | unchecked (second pass, 2026-11-21) |
| R78 | `terminal/src/lib.rs::limit_tests::the_open_file_limit_is_raised_and_leaves_room` (the raise; the message under 1,024 unchecked) |
| R79 | `terminal/src/lib.rs::limit_tests::the_open_file_limit_is_raised_and_leaves_room` (the count and the message; the refusal at `start` unchecked: it needs a process near its limit) |
| R80 | unchecked (an EMFILE from the spawn cannot be injected through `MemProcesses`) |
| R81 | unchecked (third pass, 2026-11-22) |
| R82 | `core/src/process.rs::tests::a_program_gets_a_utf8_locale_when_the_editor_has_none` |
| R83 | unchecked (D21) |
| R84 | `core/src/process.rs::tests::a_dropped_program_is_asked_to_end_then_killed` |

Untested (third pass, 2026-11-22): R80, R81 wholly; R78, R79 in part.
Untested (fourth pass, 2026-11-22): R82, R83, R84 wholly.
| R85 | `core/src/process.rs::tests::the_group_ends_with_its_leader` |
| R86 | `terminal/src/ptyd/exec.rs::tests::the_group_is_killed_when_its_leader_has_ended`, `terminal/src/ptyd/exec.rs::tests::a_signal_is_never_queued_behind_input`, `terminal/tests/remote.rs::the_relay_ends_its_programs_before_it_exits` |
| R87 | `core/src/process.rs::tests::exec_path_is_the_project_path_then_the_install_dirs_and_finding_runs_nothing`, `tests/integration/tests/lisp_builds.rs::executable_find_answers_a_program_on_the_project_path_and_runs_nothing` |

Rules no test checks: R8, R12, R16, R29, R37, R50, R52, R53, R54, R55, R58, R59, R60, R61,
R62, R64, R65, R69, R73, R75 (20), and the parts named unchecked above.

### Tests to tag

None: every test the table cites carries its `spec:` comment.

Sixth pass (2026-11-23): R86 was untested; round 6 tests it (see the table).

## 10. Divergences

- **D1** Resolved: what a killed child started outside its group is now R61.
- **D3** Resolved (leftovers): a non-owner Lisp principal holds at most 64 live processes (`PROCESSES_PER_PRINCIPAL`, `core/src/procs.rs`); `core/tests/process.rs::a_guarded_package_holds_at_most_64_programs`.
- **D4** Resolved (leftovers): `send_process_events` takes nothing while the connection is congested (`lisp-host/src/host.rs`), so the editor's held readers (R21) are the bound. Not tested end to end (R54 unchecked).
- **D5** Grant questions are queued without a cap per package (`core/src/grants.rs:607-633`):
  a package naming many programs queues a question for each (R56).
- **D6** Resolved (leftovers): the readers wait at a gate opened once every thread runs and the id is taken; a thread that cannot start kills the child, closes the gate (the readers end with nothing delivered) and takes no id (`core/src/procs.rs`). Not tested: a thread that cannot start is not made to happen in a test.
- **D7** The program a package names is shown raw: the grant question
  (`core/src/grants.rs:114-121`, `:674-678`), the refusals (`grants.rs:424-430`,
  `core/src/process.rs:937-944`) (R59).
- **D8** A pty child's kill sends `SIGHUP` to the group of its id without checking it is
  not reaped (`terminal/src/pty.rs:250-255`), and `signal` falls back to that group when
  `tcgetpgrp` fails (`:187-195`), which it does after the program ended (R60).
- **D10** Resolved (security round 2): a checked command that runs code from a directory
  starts in that directory as `Trust::resolve` resolves it (`ProcessAccess::pinned`).
- **D11** A terminal started in the daemon of terminal sessions gets its environment built
  in another order and without R71's `PATH` (`core/src/terminal/sessions.rs:326-334`): the
  `unset` names are removed before `env` is applied, so a set wins over an unset; relative
  `PATH` entries are kept and the daemon looks the program up on that `PATH`
  (`terminal/src/ptyd/server.rs:689-698`); variables that are not UTF-8 are dropped.
- **D12** Resolved (security round 2): the host marks a non-owner principal's
  `process-start` with a `dir` as `runs_code_from(dir)`.
- **D14** Broker R11 says programs are compared "as the command names it", but a core
  feature's list also matches by file name (`core/src/grants.rs:399-402`; R70). For
  `spec/security/broker.md` to settle.
- **D15** Whether a fork in another thread between `openpt` and `fcntl_setfd(CLOEXEC)`
  (`terminal/src/pty.rs:62-64`) can leak the master side into that child is unsure: macOS's
  `posix_openpt` takes no `O_CLOEXEC` (R7).
- **D16** Resolved (security round 3, SEC-0135), reproduced: `process-send`, `-close` and `-kill` carry `invoke` and `package`; the host records each process's principal and refuses a request made for another principal than the starter (the owner's code reaches all), and the runtime checks the same before it sends. Tested: `lisp-host/src/host.rs::principal_tests::a_guarded_package_reaches_only_the_processes_it_started`, `lisp/runtime/tests/process-test.rkt` "a guarded package may not write to, close or kill the owner's process". As first found: (security, R76) `own_process` (`lisp-host/src/host.rs:2059-2068`) checks only that
  the runtime started the process (`self.processes`, filled at `:2054` whoever started
  it); `ProcessSend`, `ProcessClose` and `ProcessKill` (`:1922-1942`) carry no principal,
  and `client.rkt`'s send, close and kill (`lisp/runtime/client.rkt:1190-1200`) do not
  compare `(current-package)` with the one recorded at the start (`:1185-1187`). A guarded
  package, or a remote-control client's `eval`, can write to, close or kill any process
  another package or the owner's Lisp started, by its id. Found by reading; untested.
- **D17** (R73, low) Nothing removes `EDOM_EDIT_TOKEN`, `EDOM_EDIT_SOCKET` or `EDOM_TERMINAL`
  from the editor's own environment at start (no `remove_var` in `core/src`, `shell/src`;
  they are only added, `core/src/terminal.rs:257-263`). An edom started from inside another
  edom's terminal (a development build, a scripted run) carries the outer edom's token,
  and every child it starts inherits it, which R73 rules out. A process of the user could
  read the token anyway, so the reach is small.

Third pass (2026-11-22), checked against the code:

- D5 is resolved in the code and was not marked: the grant queue holds at most 8 questions
  per package and 64 in all (`GRANT_ASKS_PER_PACKAGE`, `GRANT_ASKS_MAX`,
  `core/src/grants.rs:537-538`, checked at `:736`). Untested here (R56).
- D7 is resolved in part: the grant question shows the package and the target through
  `shown_name` (`core/src/grants.rs:712-715`, `:737`, `:792`), but the refusals still show
  the program raw: `grants.rs:444-451` (a core feature's list), `:463-469` (a Lisp grant)
  and `core/src/process.rs:544-549` (on behalf of another). D7 stays open for those.
- D8 holds as written (`terminal/src/pty.rs:187-195`, `:250-255`).
- **D18 (R78, R79, R80).** Resolved (fourth round): the shell and `edom-ptyd` raise the soft `RLIMIT_NOFILE` at start to the smaller of the hard limit and 10,240 (`edom_terminal::raise_open_file_limit`), and the shell says in `*Messages*` when it stays under 1,024; a program start (`Editor::start_process_for`'s path in `core/src/procs.rs`) and the daemon's `Create` are refused with R79's message when fewer than 64 descriptors are left (`descriptors_to_spare`, counted in `/dev/fd`); a spawn that fails with `EMFILE` or `ENFILE` says R79's message. Descriptors per guarded package in the runtime are runtime D14's (the runtime's own work). As found: Nothing calls `setrlimit` (no `RLIMIT_NOFILE` in the
  workspace), so the app runs with launchd's soft limit, and no start looks at how many
  descriptors are left; `PROCESSES_PER_PRINCIPAL` (64, `core/src/procs.rs`) counts
  processes, not descriptors.
- **D19 (R81).** No `NSProcessInfo` activity is held (`beginActivity` appears nowhere in
  `shell/`, `webview/` or `engine/`).

Fourth pass (2026-11-22), checked against the code: D18 holds as resolved (the reserve is
checked at `core/src/procs.rs:355-360`, the raise at `shell/src/run.rs:1130` and
`terminal/src/bin/edom-ptyd.rs:32`, an `EMFILE` start is told by its text
`Too many open files` or `os error 24`).

- **D20 (R82).** Resolved (round 5, 2026-11-22): `std_command` sets `LANG=en_US.UTF-8` before the command's own variables when the editor's environment sets none of `LC_ALL`, `LC_CTYPE` and `LANG` (`default_lang`). As found: Only a terminal's shell is given a locale (`terminal_lang`,
  `core/src/terminal.rs:215-223`, set at `:971` and in `core/src/terminal/remote.rs:488`).
  `detached` (`core/src/process.rs:854-866`) and `std_command` add `GIT_TERMINAL_PROMPT`
  but no `LANG`, and nothing sets one on the editor's own environment (the shell sets only
  `PATH`, `shell/src/run.rs:1115`). An edom opened from the Dock therefore runs git, jj,
  Agda (`packages/agda/src/lib.rs:751-758`) and every language server in the C locale.
  Found by reading; untested.
- **D21 (R83, R84).** Resolved (round 5, 2026-11-22): R84 in part: a dropped handle sends `SIGTERM` to the child's group and the child, and a reaper kills the group after 2 s; the shell drops the engine and waits for those ends (`wait_for_ending_programs`, 2.1 s, so that the kill is sent before the process ends). Ptys are as found. R83's question about running programs is not built. As found: The question before quitting counts buffers only (`confirm_quit`,
  `core/src/files.rs`); no running program is counted. At quit the editor is dropped after
  the loop (`shell/src/app.rs:388-391`) and each `RealHandle`'s drop sends `SIGKILL` to its
  group and its child at once (`core/src/process.rs:754-760`, `:792-797`, through
  `edom_terminal::kill_process_group`, `terminal/src/lib.rs:235-243`). A quit during a
  `git commit`, a rebase step or a fetch run by magit kills git without its cleanup and
  leaves `.git/index.lock` (or a half-finished rebase) behind, with no question first.
  Found by reading; untested.
- **D22 (R85; D21 rechecked).** Resolved (remote fixes, 2026-11-22): the reaper waits the grace, kills the group whether or not the leader ended, and only then reaps the leader. A program that ends at the request still holds the quit's wait for the grace (2 s). As found: D21's fix is there: a dropped `RealHandle` sends
  `SIGTERM` to the group and the child and a reaper kills the group after 2 s
  (`core/src/process.rs:812-859`). But the reaper's loop takes the leader's exit as the
  group's end: `try_wait` returning the leader's status breaks the loop without a kill
  and reaps the leader (`:832-842`), so a member of the group that ignored `SIGTERM` runs
  on after the handle is gone, and after the quit (the quit's wait counts reapers, not
  groups: `wait_for_ending_programs`, `:801-808`). Before round 5 the drop sent `SIGKILL`
  to the group at once while the leader lived (`kill_all`, `:754-761`). The group cannot
  be killed after the leader is reaped, since its id may then be another's: R85 asks for
  the kill before the reap. Found by reading.
- **D23 (R86; sixth pass).** Resolved (round 6, 2026-11-23): a stop is no longer queued behind input (remote-files D57) nor lost with the link (D56); a program on pipes has its leader's end learned without reaping it (`waitid` with `WNOWAIT`), so its group id stays its own, and at the channel's end the group gets `SIGHUP` and, at `HANGUP_GRACE`, `SIGKILL` whether or not the leader ended, the leader reaped only then (`Leader`, `Target::hang_up`, `terminal/src/ptyd/exec.rs`). Test: `terminal/src/ptyd/exec.rs::tests::the_group_is_killed_when_its_leader_has_ended`. As found: A program on a host whose stop is queued behind its input is
  never stopped (remote-files D57), and one whose link drops runs on (remote-files D56).
  After a program's leader on a host is reaped, the hangup is skipped
  (`terminal/src/ptyd/exec.rs:681`, `:716`): members of its group that redirected their
  output (`nohup`, `git maintenance`) run on, where R85 kills the group here. Found by
  reading.

### Seventh pass (2026-11-24)

D23 holds: a program on pipes is learned to have ended without being reaped
(`Leader`), its group gets `SIGHUP` and, at `HANGUP_GRACE`, `SIGKILL` at its channel's
end whether or not the leader ended, and is reaped only then (`Target::hang_up`,
`terminal/src/ptyd/exec.rs:953-973`). A program on a pty is not signalled once its leader
is reaped (`Target::gone`, `exec.rs:906-911`), as here, where the end of a session's
leader hangs up its terminal's foreground group. The relay ends what runs before it exits
(`Channels::end_all`, `exec.rs:1051-1061`). The input a program has not taken can be cut
short while its channel lives (remote-files D69).

### Ninth pass (2026-11-24)

Rechecked: the choke point refuses a native feature's start while another principal acts
unless that principal holds the grant too (`ProcessAccess::check`,
`core/src/process.rs:608-628`); the remote runner shares the owner's trust list rather
than a copy (`core/src/trust.rs:95-103`). A Lisp `process-start` names its package
(`call-as-package`), so remote control's `eval` asks for its programs as `remote-control`
even after it has gone on in the background (remote-control D33 covers its other
requests).

- **D24 (security rules whose tests do not cross the boundary; medium as a class).** The
  boundary a guarded package uses is its runtime's `process-start` through the Lisp host,
  where its principal is decided (`request_principal`, `lisp-host/src/host.rs:1790-1806`),
  and for remote control the socket. Only R18 is checked there
  (`core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it`).
  R67 (`once` is one start), R72 (the owner's environment) and R74 (never edom's own
  relays) are checked by calling `Editor::start_process` with a `Principal::Lisp` the test
  builds (`core/tests/grants.rs:382-395`, `:638-660`, `:712-725`), and the native-command
  case of §7 by `core/tests/principals.rs::programs_need_a_process_grant_whichever_feature_starts_them`
  inside the core. None would notice a request whose principal the host resolves to the
  owner (the eighth pass's hole, remote-control D33). R75 is untested at any level.
