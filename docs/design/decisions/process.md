# Decisions: the process primitive

Same format as `../decisions.md`. This is item 1 of "What this says to build next" in
`../../notes/porting.md`: running a program, writing to it and reading what it prints, from the core
and from Lisp, under a capability check. It grows the choke point of PICK-0001
(`docs/design/decisions/pickers.md`) and the ptys of the terminals (`docs/design/decisions/terminal.md`). agda2-mode,
helia, majutsu, magit and the language servers all need it (`../../notes/package-survey.md`), so it is kept
general: bytes in, text out, no framing.

## PROC-0001 Piped children through the same choke point

- **Date:** 2026-11-15
- **Context:** The choke point could run a program and read its standard output (pickers) or
  run one on a pty (terminals). Language servers, Agda and helia need a long-running child
  with all three standard streams as pipes.
- **Decision:** `ProcessRunner::spawn_piped(&ProcessCommand) -> PipedChild { stdin, stdout,
  stderr, handle }` beside `spawn` and `spawn_pty`, with a refusing default. `RealProcesses`
  pipes all three; `MemProcesses::piped_program` plays a scripted program (`FakePiped`: what it
  prints at start, a function from each piece of input to what it prints on each stream and
  whether it exits, and the status it exits with when its input is closed). `ProcessCommand`
  already carried the working directory and environment; nothing changed there.
- **Alternatives:** One `spawn` with a mode enum (breaks every runner for nothing); a pty for
  everything (servers want clean pipes and a separate standard error).

## PROC-0002 The capability check is a policy the host installs, asked for `external`

- **Date:** 2026-11-15
- **Context:** Invariant 4. PICK-0001 left `ProcessAccess::check` allowing everything.
- **Decision:** Every start names a `Principal` (`Core("pickers" | "terminal" | "lsp")` or
  `Lisp { command }`) and `ProcessAccess::check` puts a `ProcessRequest { command, principal,
  effect: External }` to the `ProcessPolicy` installed with `Editor::set_process_policy`
  (`None`, the default, allows everything). A refusal is `ProcessErrorKind::Denied`, which the
  protocol reports as `process-denied`. Replacing the runner keeps the policy. The policy runs
  on the thread that starts the program and must not block.
- **Alternatives:** A grant table in the core now: there is no capability system to keep it
  in, and the hook is where it will go.

## PROC-0003 Long-running children held by the editor, three threads each

- **Date:** 2026-11-15
- **Context:** Invariant 5: the editor's thread never reads, writes or waits on a child.
- **Decision:** `Editor::start_process(command, principal) -> ProcessId` (`core/src/procs.rs`).
  A writer thread takes what `process_send` queues (so a child that does not read never holds
  the editor) and closes the input on `process_close_input`; two readers decode standard output
  and error as UTF-8, keeping back a character cut between reads, and push text into an inbox,
  then call the background waker. The last reader to finish waits for the child and pushes the
  exit, so the exit always follows all output. `take_process_events` empties the inbox, joining
  consecutive pieces of one stream, and forgets processes whose exit it returns. A reader stops
  while 1 MiB of its process's output waits untaken (`PROCESS_OUTPUT_HELD`), which pushes back
  on a child that prints faster than its output is used. `process_kill` kills; the exit then has
  no status. Dropping the editor kills every child.
- **Alternatives:** Delivering output in `poll_background` to registered callbacks (callbacks
  holding `&mut Editor` make borrowing awkward, and the only consumer so far is the Lisp host);
  bytes instead of text (the protocol carries strings only; binary output is out of scope).
- **Consequence:** Only the Lisp host consumes these events today. A core feature that wants a
  child (the LSP client) uses `spawn_piped` directly and owns its threads, so that it can parse
  on them (LSP-0003).

## PROC-0004 Lisp starts processes over protocol version 4; version 3 still accepted

*Revised by 0059: `#lang control` exports them by Emacs's names, `process-send-string`,
`process-send-eof` and `kill-process`.*

- **Date:** 2026-11-15
- **Context:** Lisp packages (helia, Agda's front end, majutsu) must run programs; the Lisp must
  stay off the hot path.
- **Decision:** Requests `process-start` (program, args, dir, env, the invoke), `process-send`,
  `process-close`, `process-kill`; notifications `process-output` (process, stream, data) and
  `process-exit` (process, code or `()`). `docs/reference/protocol.md` section 7 and the changelog have the
  details. The host checks the invoke's effect class (`external` needed, `effect-denied`
  otherwise; no invoke, as in an init file or a callback, is allowed and still goes to the
  policy), remembers which processes the runtime started (only those can be written to, and only
  their events are sent), sends output once per pump cut into 1 MiB pieces, and kills them when
  the runtime dies or is restarted. The core accepts `hello` with version 3 or 4 and welcomes the
  runtime in the runtime's own version: version 4 only adds requests a version 3 runtime never
  sends and notifications about processes it never started (`MIN_PROTOCOL_VERSION`). The
  runtime speaks 4.

  On the Racket side, `start-process` takes `#:on-output (stream text)` and `#:on-exit (code)`
  callbacks, which run on the command thread between commands, like hook handlers, with the
  buffer of the command that started the process (or `#:buffer`) as the current buffer, so a
  callback can insert what was printed; each callback's edits are one batch and one undo step.
  `#:lines? #t` hands over whole lines (done in Racket, per stream; a last unterminated line comes
  before the exit). `#lang control` exports `start-process`, `process-send`,
  `process-close-input` and `process-kill`.
- **Alternatives:** Exact version match as before (a needless break for a runtime that never
  uses processes); line framing in the core (Agda's and helia's framing differ; Lisp can split
  lines cheaply, and JSON stays in Rust per `packages.md`).
- **Not done:** signals other than kill, ptys from Lisp, binary data, a process list for
  `list-processes`, a Unix-socket client for helia (`net.rs` is the seam; see the report).

## PROC-0005 The environment of a project from direnv, at the choke point

- **Date:** 2026-11-15
- **Context:** `porting.md` row 10. The owner's Emacs runs `envrc-global-mode` (`packages.el`):
  every buffer gets the environment direnv computes for its directory, which is how eglot
  finds a `tinymist` that lives only in a project's devShell (`typst.el`), and how Agda,
  helia and the compilers of a flake are found. Without it a language server is found only
  when edom was started inside the devShell.
- **Decision:** `packages/envrc/src/lib.rs`, applied by `ProcessAccess` to every start
  (`spawn`, `spawn_pty`, `spawn_piped`), so the pickers' `rg`, jj and git, terminals,
  language servers and Lisp's processes all get it without asking. The directory is the
  command's `dir`, or the editor's working directory. The nearest directory at or above it
  with an `.envrc` (looked up again after 2 s) is the key; its environment is what
  `direnv export json` prints there, run once on a thread of its own through the same runner
  and capability check (principal `Core("direnv")`) with direnv's own `DIRENV_DIR`,
  `DIRENV_FILE`, `DIRENV_DIFF` and `DIRENV_WATCHES` removed from its environment (as the
  owner's `utils.el` scrubs them), so that the result is the project's environment over the
  editor's. It is kept until a file in `DIRENV_WATCHES` changed (decoded: URL-safe base64 of
  zlib-compressed JSON, `{path, modtime, exists}`; the `.envrc` always counts), which costs a
  `stat` per watched file at each start. Variables set to null are unset in the child
  (`ProcessCommand::unset`, new, with `env_remove`); what the caller sets itself wins.
  - **Waiting.** A program read off the editor's thread (pickers, vc) waits for an
    environment being computed, 60 s at most (`DIRENV_WAIT`). The editor's thread never waits:
    a terminal or a Lisp process started meanwhile gets the environment computed before, if
    any. The language client instead does not start a server while its root's environment
    is being computed, and tries again after each command and when it arrives
    (`project_env_poll` in `poll_background`, which the waker triggers). The environment of
    the current buffer's directory is asked for after every command
    (`project_env_after_command`), so it is usually there before anything needs it.
  - **Refusals.** A blocked `.envrc` (direnv exits 1 with "is blocked") or a failing one is
    kept as failed for 5 s and then asked about again; the message is shown once in the echo
    area, prefixed `direnv: `. edom never runs `direnv allow`. (Since SEC-0012 a blocked one
    waits for a change of the `.envrc` instead, and `envrc-allow` runs `direnv allow` on the
    owner's typed answer.)
    Without direnv on `PATH` nothing is shown or tried again.
  - **Mode line:** `envrc` when the buffer's directory has an environment, `envrc…` while
    it is computed, `envrc!` when direnv refused (envrc-mode's lighter says `envrc[on]` and
    `envrc[error]`; since SEC-0012 edom says `envrc[error]` and `envrc[blocked]`).
  - **Off by default** (`Editor::set_project_env(None)`): tests and benches run no direnv.
    The app turns it on with `DirenvConfig::default()`; tests pass their own `XDG_*` dirs in
    `DirenvConfig::env`, so the owner's allow list is never read or written.
  - **API:** `Editor::set_project_env`, `project_env_status(buffer)`,
    `project_env_status_in(dir)`, `project_env_loading(dir)`, `prepare_project_env(dir)`.
- **Alternatives:** Per-buffer environments as envrc.el keeps them (buffer-local
  `process-environment`): every caller would have to pass the buffer; the directory is what
  the choke point has. Running `direnv exec` for every child: a direnv run (and a nix
  evaluation check) per `rg`. Watching files with FSEvents: a `stat` per start is cheap and
  needs no thread. Asking direnv whether anything changed (`direnv export` with the last
  `DIRENV_DIFF` set): a process per start.
- **Dependency:** `miniz_oxide` 0.8 in the core, for zlib; pure Rust, already in the build
  through `png`.
- **Not done:** a child of a buffer without a directory of its own (a Lisp process given no
  `dir`) gets the environment of the editor's working directory, not of its buffer;
  `direnv reload` as a command (since SEC-0012: `envrc-reload`); `.env` files (direnv's `load_dotenv`).

## PROC-0006 Children without a pty in a session of their own

- **Date:** 2026-11-15
- **Context:** VC-0002's risk: an ssh that asks for a passphrase on `/dev/tty` when edom was
  started from a terminal waits there for ever, and a push or fetch never ends.
- **Decision:** `RealProcesses` starts every child without a pty (`spawn`, `spawn_piped`)
  with `setsid()` between fork and exec: it leads a new session and process group with no
  controlling terminal, so opening `/dev/tty` fails (ENXIO) and ssh or git fail at once with
  their own message ("Permission denied (publickey)", "could not read Username"), which the
  vc buffers show. `setsid` needs `pre_exec`, which is `unsafe`: it is
  `edom_terminal::detach_from_terminal` in `terminal/src/sys.rs`, beside the pty's
  `setsid` + `TIOCSCTTY`, with its SAFETY comment (one async-signal-safe system call through
  rustix). Such children also set `GIT_TERMINAL_PROMPT=0` unless the editor's environment
  or the caller names it. `SSH_ASKPASS` and `GIT_ASKPASS` are left alone: a program named
  there is a window the user configured, it does not hang on a terminal, and ssh uses
  `SSH_ASKPASS` without a terminal only when `DISPLAY` or `SSH_ASKPASS_REQUIRE` says so. Keys
  in ssh-agent or the macOS keychain work as before. Programs on a pty (terminals) are
  unchanged: they lead a session whose terminal is their own.
- **Alternatives:** `CommandExt::process_group(0)` (safe): the child keeps the controlling
  terminal, and reading `/dev/tty` from a background group stops it with `SIGTTIN`, which
  is a hang of another kind. A `setsid` program as a wrapper: macOS has none. Forcing ssh's
  `BatchMode` through `GIT_SSH_COMMAND`: overrides the user's `core.sshCommand`.
- **Consequence:** a `C-c` in the terminal edom was started from no longer reaches its
  children, and they are not sent `SIGHUP` when that terminal closes. Language servers end
  when their input closes, which happens when edom exits; everything else is killed on drop
  as before (PROC-0003).

## PROC-0007 Settled details of held processes and `installed`

- **Date:** 2026-11-21
- **Context:** the specification (`docs/spec/platform/processes.md`) found four places where the
  code, its comments and the reference disagreed or left the behaviour to chance.
- **Decision:**
  - A send is accepted at once and written by the writer thread (PROC-0003), so a send whose
    write fails because the program closed its input has already been answered `ok`: it and
    what was queued after it are dropped, and only sends made after the writer stopped fail
    with `process-failed`. The reference now says so instead of "after the process stopped
    reading".
  - With `#:lines?`, the last lines kept at the end are passed standard output's first, then
    standard error's, instead of in a hash table's order.
  - `installed` looks for a relative path with a slash (`./build.sh`) in the command's
    directory, as `spawn` runs it, instead of answering `Some(false)`.
  - The last piece a reader decodes after its stream ended calls the background waker like
    every other piece.
  - `unknown-process` keeps two messages: the core's (`No process N is running`) for native
    callers and the host's (`no process N of this runtime is running`), which is the one a
    runtime sees, since the host checks first.
- **Alternatives:** waiting for each write before answering a send (the editor's thread would
  wait on a child, against PROC-0003); one message for both checks (the host's says why a
  process another runtime started is refused).


## PROC-0008 A guarded principal's processes are counted; ids only for children that run

- **Date:** 2026-11-22
- **Context:** spec/platform/processes.md D3, D4, D6.
- **Decision:** a non-owner Lisp principal holds at most 64 live processes, refused
  before the choke point. The readers of a new child wait at a gate opened once every
  thread runs and the id is taken; a thread that cannot start kills the child and closes
  the gate. The host takes no process events while its outbox is congested, so the
  editor's held readers bound them.
- **Tested:** `core/tests/process.rs::a_guarded_package_holds_at_most_64_programs`.

## PROC-0009 Programs end as in a terminal: SIGTERM, then SIGKILL after 2 s

- **Date:** 2026-11-22
- **Context:** a dropped handle (a quit, a buffer killed) sent `SIGKILL` to the child's
  group at once, so a git commit, rebase step or fetch killed by a quit left
  `.git/index.lock` behind (spec/platform/processes.md D21); programs started from the
  Dock ran in the C locale (D20).
- **Decision:** a dropped handle sends `SIGTERM` to the group and the child, and a reaper
  thread kills the group after 2 s if the child has not ended; the shell drops the engine
  after its loop and waits at most 2.1 s for those ends, so that the last kill is sent
  before the process exits. `ProcessHandle::kill` keeps its `SIGKILL`. A child is given
  `LANG=en_US.UTF-8` when the editor's environment sets none of `LC_ALL`, `LC_CTYPE`,
  `LANG`, before the command's own variables.
- **Alternatives:** a synchronous wait at every drop (holds the editor's thread); killing
  what is left at exit from a list of pids (a pid may be reused once reaped).
- **Tested:** `core/src/process.rs::tests::a_dropped_program_is_asked_to_end_then_killed`,
  `::a_program_gets_a_utf8_locale_when_the_editor_has_none`.

## PROC-0010 The group is killed at the grace's end, and the leader reaped only after

- **Date:** 2026-11-22
- **Context:** PROC-0009's reaper polled the leader with `try_wait`, which reaps it: when
  the leader ended at `SIGTERM` the loop stopped without a kill, and a member of the group
  that ignored `SIGTERM` ran on after the quit (spec/platform/processes.md D22).
- **Decision:** the reaper sleeps the grace, sends `SIGKILL` to the group and the child,
  and only then waits for the leader, whose unreaped id keeps the group's from being
  anyone else's. A program that ends at once still holds its reaper, and a quit's wait,
  for the grace (2 s).
- **Alternatives:** `waitid` with `WNOWAIT` to see the leader end without reaping it, and
  a look for other members (`proc_listpgrppids`): `unsafe` outside the glue modules, and a
  member can still outlive the look.
- **Tested:** `core/src/process.rs::tests::the_group_ends_with_its_leader`.
