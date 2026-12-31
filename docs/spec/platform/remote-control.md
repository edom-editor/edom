# Remote control (API 4) and the edit server

## 1. Scope

This file covers the two local sockets through which programs outside the editor drive a
running edom:

- **Remote control**, API version 4: the control socket in `$TMPDIR/edom-ctl/`, how it
  authenticates, frames and schedules requests, what each method (`version`, `open`,
  `run`, `keys`, `query`, `eval`, `subscribe`, `unsubscribe`, `cancel`) requires and
  answers, the settings `remote-control-reads`, `remote-control-methods` and
  `remote-control-grants`, the hold that `open` puts on project code, the events, and the
  log `*remote-control*`. The client `edom-ctl` is covered as far as it shapes requests.
- **The edit server**: the socket that `edom-edit` (`$EDITOR` in edom's terminals) and a
  second launch of edom use, the commands `server-edit` and `server-edit-abort`, and the
  client `edom-edit`.

Usage and examples are in `docs/reference/remote-control.md`, and the reasons are in
decisions 0036, 0070, 0092, 0103 and TERM-0025, and in SEC-0008, SEC-0086, SEC-0088,
SEC-0091, SEC-0097 and SEC-0104. The following are out of scope: the principal model
itself and the per-command check that runs at every depth (`spec/security/principals.md`),
the grants and the owner-only question delay (`spec/security/grants-trust.md`), and the
process choke point (`spec/security/broker.md`). This file states only what remote
control adds to each. The terminal daemon's socket (`edom-ptyd`) is in
`spec/platform/terminals.md`.

## 2. Terms

- **Client**: a process connected to the control socket. Its principal is
  `remote-control` (`REMOTE_CONTROL`).
- **Owner**: the user edom runs as and for. His code is his init files' packages
  (`spec/security/principals.md`).
- **Connection**: one accepted stream on the control socket. It is numbered from 1 in the
  order of acceptance.
- **Request**: one line a client sends. Once it has been read and authenticated it gets a
  *serial* (from 1, editor-wide, in the order the editor takes requests in).
- **Take-up**: the editor's thread looks at a request in `Editor::remote_control_next`,
  which the session calls between frames. The take-up answers the request, asks the owner
  about it, or hands it to the session as `RemoteWork`.
- **Serving**: the interval during which a command or key runs for a request
  (`Editor::set_remote_control_serving(true)` until `false`;
  `Editor::running_for_remote_control`).
- **Owner-only question**: a prompt made with `Prompt::owner_only` (a grant, trust or
  remote-control question; `spec/security/grants-trust.md`).
- **Foreign prompt** (for a request): a minibuffer prompt that is open and that none of
  that request's own keys opened.
- **Edits-only command**: a native command that `Editor::command_edits_only` holds for
  (the `EDITS_ONLY` list and evil's generated motions and text objects,
  `spec/security/principals.md`).
- **Evaluating command**: one that `Editor::command_evaluates` holds for (`Command::evaluates`
  or `Editor::mark_evaluates`; SEC-0088).
- **Held buffer**: a buffer that `open` created and that the owner has not yet run a
  command in (`Editor::remote_control_holds`).
- **Code held**: the flag `ProcessAccess::set_code_held`, which is shared by every copy of
  the process access.
- **Look**: one call of `remote_control_next`, at which events are worked out.
- **Edit client**: a process connected to the edit server socket (`edom-edit`, or a
  second launch of edom).

## 3. Interface

### Package and settings (`packages/remote-control`)

The package `remote-control` is native and has `enabled_by_default = false`. It is enabled
by `(use-package remote-control)` (decision 0128). Disabling it stops the server and
recomputes the grants (`remote_control_grants_changed`).

| Name | Type | Default | Who may set it |
|---|---|---|---|
| `remote-control-mode` | global minor mode, effect `external` | off | anyone who may run an `external` mode command; it is a switch, not a grant |
| `remote-control-reads` | boolean | `#f` | the owner only (R25) |
| `remote-control-methods` | list of `open`, `run`, `keys`, `query`, `eval`, `subscribe` | all six | the owner only (R25) |
| `remote-control-grants` | list of `processes`, `network`, `files`, `external` | `()` | the owner only (R25) |

Setting `remote-control-grants` calls `remote_control_grants_changed`. That call gives the
principal `remote-control` the blanket `process` grant exactly while `processes` is listed.

### Commands

| Name | Effect | Keys | Contract |
|---|---|---|---|
| `remote-control-answer` | `pure` (marked evaluating) | none | Takes `SERIAL NONCE VALUE OUTPUT`. It is the Lisp half's answer to an `eval` (R40). Never run for a client. |
| `remote-control-eval` (Lisp, `lisp/init/remote-control.rkt`) | `external` (marked evaluating) | none | Takes `SERIAL NONCE CODE CAPABILITIES`. It evaluates a client's code (R41). It refuses to run when a Lisp command asked for it. |
| `server-edit` | `local` | `C-c C-c` in layer `edit-client`, `Z Z` in `edit-client/normal` | Finishes the current edit-client buffer (R72). |
| `server-edit-abort` | `local` | `C-c C-k` in `edit-client`, `Z Q` in `edit-client/normal` | Cancels the current edit-client buffer (R72). |

### Settings of the edit server

| Name | Type | Default | Contract |
|---|---|---|---|
| `edit-server-input-method` | string or nil | nil | The input method that is turned on in prose and commit-message buffers opened for an edit client (R71). |

### Buffers

- `*remote-control*`: the log (R63). It is read-only and is created on the first line.

### Rust API (`edom_core`)

- Constants: `REMOTE_CONTROL = "remote-control"`, `REMOTE_CONTROL_API = 4`,
  `REMOTE_CONTROL_API_MIN = 1`, `REMOTE_CONTROL_DIR_NAME = "edom-ctl"`,
  `REMOTE_CONTROL_SOCKET = "ctl.sock"`, `REMOTE_CONTROL_TOKEN = "ctl.token"`,
  `REMOTE_CONTROL_LOG = "*remote-control*"`, `REMOTE_REQUEST_LIMIT = 1 << 20` (bytes),
  `REMOTE_CLIENT_LIMIT = 8`, `REMOTE_EVENT_QUEUE = 256`, `REMOTE_PIPELINE_LIMIT = 64`,
  `DEFAULT_CONFIRM_TIMEOUT = 60 s` and `DEFAULT_RUN_TIMEOUT = 60 s` (both on the editor's
  monotonic clock, `Instant`), and `SCOPED_METHODS`. For the edit server:
  `EDIT_REQUEST_LIMIT = 64 * 1024` (bytes), `EDIT_CLIENT_LIMIT = 8`,
  `FORWARD_TIMEOUT = 10 s`, `EDIT_CLIENT_LAYER`, `EDIT_CLIENT_NORMAL_LAYER`,
  `EDIT_SERVER_ERROR = "edit-server-error"`, `ZSH_SHIM` and `EDIT_SERVER_INPUT_METHOD`.
- Front end: `Editor::set_remote_control_dir(Option<PathBuf>)` and
  `default_remote_control_dir()` (`std::env::temp_dir()/edom-ctl`), `set_remote_control(bool)`,
  `remote_control_on`, `remote_control_socket`, `set_remote_control_window(bool)`,
  `set_remote_control_timeouts(confirm, run)` (for tests), `remote_control_next() ->
  Option<RemoteWork>`, `remote_control_ran(serial, RemoteRan)`,
  `remote_control_key_fed(serial, Result)`, `set_remote_control_serving(bool)` and
  `remote_control_log_text`.
- Queries: `remote_control_reads`, `remote_control_methods`, `remote_control_capabilities`,
  `remote_control_holds(BufferId)` (also `Ed::remote_control_holds` for packages) and
  `running_for_remote_control`.
- Clients for tests and tools: `remote_control_call(dir, method, params, timeout)` and
  `remote_control_send(socket, line, timeout)`, `peer_verdict` and `constant_time_eq`.
- Edit server: `Editor::start_edit_server(path)`, `edit_server_socket`,
  `set_terminal_editor(Option<TerminalEditor>)`, `is_edit_client_buffer`,
  `open_forwarded(Forwarded)`, `take_raise_request`, `Forwarded::to_request_line` and
  `forward_to_running(socket, &Forwarded)`.

### Programs

- `edom-ctl` (`shell/src/bin/edom-ctl.rs`) has the forms `[--json] [--dir D] METHOD ARGS...`,
  where METHOD is one of `open`, `run`, `keys`, `version`, `eval`, `query` and `watch`
  (`watch` sends `subscribe`). See R76.
- `edom-edit` (`shell/src/bin/edom-edit.rs`) has the form `[+LINE[:COL]] FILE...`. See R75.

### Environment given to terminals

`EDITOR`, `VISUAL` and `EDOM_EDITOR` name the client, `EDOM_EDIT_SOCKET` names the edit
socket, `EDOM_EDIT_TOKEN` holds its token (R64),
and `EDOM_TERMINAL` holds the terminal's serial. For zsh, `ZDOTDIR` points at the
shim and `EDOM_USER_ZDOTDIR` carries the user's own `ZDOTDIR`. See R74.

## 4. Behaviour

### Listening

- **R1.** Remote control MUST NOT listen unless all three of these hold: the package
  `remote-control` is enabled, `remote-control-mode` is on, and the front end has given a
  directory (`set_remote_control_dir(Some(..))`). An editor that is new has none of the
  three.
- **R2.** The app MUST give a directory (`default_remote_control_dir()`) only in the
  instance that holds the single-instance lock (decision 0036). It MUST give none in
  scripted runs, test runs and bench runs.
- **R3.** When the server starts, the directory is created recursively with mode 0700 if
  it is missing. It MUST then be a directory (not a symbolic link) owned by edom's uid
  whose mode has no bit of `0o077`. Otherwise the start fails with the error kind
  `remote-control-error` (message `remote control: DIR is not private: WHY`), and nothing
  listens. Turning `remote-control-mode` on then returns that error.
- **R4.** The socket is `DIR/ctl.sock`. If a file is at that path and a connection to it
  succeeds, the start fails (`... is in use`). If a file is there and no connection
  succeeds, the file is removed and the socket bound. Once it is bound, the socket's mode
  MUST be set to 0600, whatever the umask (`NetAccess::listen_socket`, which also applies
  the socket check of `spec/security/broker.md`).
- **R5.** At every start the server MUST draw 32 bytes from the system's random generator
  (`ring::rand::SystemRandom`) and write their lowercase hexadecimal form (64 characters)
  followed by `\n` to `DIR/ctl.token`. An existing token file is removed first. The new
  file is created exclusively (`create_new`), with mode 0600, and synced. If the generator
  fails, the start fails. If the write fails, the socket is removed and the start fails.
- **R6.** The server stops when the mode is turned off, when the package is disabled, when
  the front end changes the directory, or when the editor is dropped. On stopping, the
  listener MUST be told to stop, `ctl.sock` and `ctl.token` MUST be removed (the directory
  stays), every request not yet answered MUST be answered `stopped`, and every connection
  MUST be finished. If a request line arrives after the stop, the connection answers it
  `stopped` (id `null`) and ends.
- **R7.** A successful start MUST write the log line `start <socket, abbreviated> =>
  listening`.

### Connections

- **R8.** For each accepted connection, the server MUST compare the peer's uid (as
  `edom_terminal::peer_uid` gives it) with edom's uid. If they differ, or the uid cannot
  be found, the connection is answered with one line, `{"id": null, "ok": false, "error":
  {"kind": "unauthorized", ...}}`, the log gets the line `connect => refused: WHY`, and the
  connection is closed without reading anything.
- **R9.** At most 8 connections are served at once. The connection beyond that is answered
  `busy` (id `null`, `8 clients are connected already`) and closed. That refusal is not
  logged.
- **R10.** A read that waits 600 s (editor's wall clock, socket timeout) ends the
  connection's input, as end of file does. A write that waits 30 s, or fails, closes the
  connection. The connection is also closed when 128 answers (twice
  `REMOTE_PIPELINE_LIMIT`) are waiting to be written. When the editor sees a closed
  connection, every request of that connection is dropped as in R62, and the connection
  is forgotten.

### Framing and authentication

- **R11.** Each direction carries one JSON value per line, terminated by `\n` (0x0A). A
  request line, its newline included, MUST be at most 1,048,576 bytes. A longer line is
  answered `too-large` (id `null`) and logged, and the connection ends once that answer is
  written. Bytes that are not valid UTF-8 are replaced (U+FFFD) before parsing. A line
  that is empty after trimming whitespace is ignored.
- **R12.** A request is an object with these members: `id` (any JSON value, `null` when
  absent, echoed in the answer), `token` (a string), `api` (optional), `method` (a string)
  and `params` (an object, `{}` when absent). Other members are ignored.
- **R13.** A request line is checked in this order, and the first failure decides the
  answer:
  1. not JSON → `bad-request` (`not JSON: ...`), id `null`;
  2. the token: `token` (missing is the empty string) compared with the server's token by
     `constant_time_eq`, which takes time that depends only on the lengths. A mismatch is
     answered `unauthorized` with the request's `id`, and after that answer nothing more of
     the connection is read or answered;
  3. `api`, when present: not an unsigned integer → `bad-request`; outside `1..=4` →
     `unsupported-api`, with a message naming `1 to 4`;
  4. `method` missing or not a string → `bad-request`; `params` not an object →
     `bad-request`;
  5. the method's parameters (R26, R31, R36, R44, R51, R52, R59) → `bad-request` or
     `unknown-event`;
  6. a method name that is not one of the nine → `unknown-method`.
- **R14.** Every refusal in R13 is logged (`METHOD => refused (KIND): MESSAGE`). Steps 1
  and 3–6 are answered in the request's turn (R17), and the connection stays open.
- **R15.** The token a client gave MUST NOT appear in the log or in any answer.
- **R16.** An answer is `{"id": ID, "ok": true, "result": R}` or `{"id": ID, "ok": false,
  "error": {"kind": K, "message": M}}`. An event is `{"event": NAME, "seq": N, "data": D}`
  with no `id`. The notice of dropped events has no `seq` (R57).

### Scheduling

- **R17.** The editor MUST take up a connection's requests one at a time, in the order they
  were read. It MUST NOT take up a request while an earlier request of the same connection
  is unanswered. A connection's lines are written in the order they were queued, and
  queued answers are written before queued events.
- **R18.** If 64 requests of a connection are read and not yet answered, a further request
  of that connection (other than `cancel`) MUST be answered `busy` (`64 requests of this
  connection wait`) without being taken up. That answer is queued at once, ahead of the
  answers to the earlier requests still pending: it is the one exception, with `cancel`
  (R19), to R17's order, and a client matches answers by `id`.
- **R19.** `cancel` is handled as it is read, not in its turn (R59).

### Authorisation common to the methods

The client's principal and the check applied to every native command that runs while it
is served are in `spec/security/principals.md`. The rules here are the checks remote
control makes before any of that happens.

- **R20.** At take-up, a request whose method is one of `SCOPED_METHODS` (`open`, `run`,
  `keys`, `query`, `eval`, `subscribe`) and is not listed in `remote-control-methods` MUST
  be answered `not-allowed`. The message lists the allowed methods, or `version` when none
  are listed. This check comes before every other check of the take-up. `version`,
  `cancel` and `unsubscribe` are always allowed. While the package is not registered,
  every method is allowed.
- **R21.** While `remote-control-reads` is not `#t`, every `query` (unknown names
  included), `eval` and `subscribe` MUST be answered `reads-off`, without being
  evaluated.
- **R22.** A successful `run` or `keys` MUST be answered `{}` while reads are off. While
  reads are on it MUST be answered `{"buffer": NAME, "point": P, "message": M|null,
  "prompt": BOOL}`, where `P` is point in characters (0-based) in the current buffer and
  `prompt` says whether a minibuffer prompt is open afterwards.
- **R23.** While reads are off, a `run` or `keys` that fails because its command failed
  MUST be answered with the command's error kind only if that kind is 1 to 40 bytes, each
  a lowercase ASCII letter, an ASCII digit or `-`. Any other kind is answered as `error`.
  The message is the fixed text `the command failed (KIND); edom shows why, and remote
  control does not say while reads are off`. The log keeps the command's own kind and
  message. Refusals made by remote control itself (`not-allowed`, `busy`, `declined`,
  `timeout`, `no-window`, `unknown-command`, `cancelled`) are sent as they are. They quote
  only what the client sent.
- **R24.** When reads are turned off, the next look MUST clear every connection's
  subscriptions. An `eval` that ends after that point MUST be answered `reads-off`,
  whether it ended with a value or an error.
- **R25.** A value for any setting of the package `remote-control` whose origin is not the
  owner's (the client, or a guarded package's code) MUST be refused (`not-granted`),
  whatever carries it (`package-set`, a prompt, `setopt` in `eval`). In addition, `run`
  (and a prompt a client's key accepted) of `package-set` with first argument
  `"remote-control"`, or with first argument `""` and second argument starting
  `remote-control-`, MUST be refused `not-allowed` at once, without a question. A
  `run-command` from `eval` of such a `package-set` MUST fail `effect-denied`.

### `version`

- **R26.** `version` takes no parameters. Its answer is `{"api": 4, "api-min": 1, "edom":
  CORE_CRATE_VERSION, "methods": [the nine method names], "queries": [the nine query
  names], "events": [the five event names], "reads": BOOL, "allowed": [the allowed scoped
  methods, in SCOPED_METHODS order]}`. It is answered whatever the reads setting and the
  methods setting say.

### `run`

- **R27.** Parameters: `command` (a string, required). `args` (absent, `null`, or an
  array) is converted per element: `null` → nil, a boolean → a boolean, an integer that
  fits i64 → an integer, a string → a string, an array → a list (recursively). A number
  with a fraction or out of range, or an object, makes the request `bad-request`.
  `prefix` (absent, `null`, or an integer that fits i64) is the prefix argument.
- **R28.** Before a `run` is handed on (and for each command a key would run, R33), the
  checks are made in this order:
  1. a remote-control setting (R25) → `not-allowed`;
  2. an evaluating command → `not-allowed` (whatever its class);
  3. no such command → `unknown-command` (`no command NAME`);
  4. an owner-only question open → `busy`;
  5. a foreign prompt open → `busy`;
  6. the effect is taken to be `external` for `exit-minibuffer`, and the command's
     declared class otherwise. The command runs without a question when the effect is
     `pure`, or when it is not `external` and the command is either a Lisp command
     (`HandlerKind::Remote`) or an edits-only native command. It also runs without a
     question when `remote-control-grants` lists `external`, or when the grants hold a
     `command` grant for `remote-control` on that name (an `always` given before
     SEC-0086);
  7. otherwise the owner is asked (R30).
- **R29.** A `run` that passes R28 is handed to the session as `RemoteWork::Command`, and
  the session runs it as `M-x` does in the current buffer. While it runs, the session MUST
  mark serving (`set_remote_control_serving(true)`), with these effects:
  - native commands at every depth are checked for the principal `remote-control`
    (`spec/security/principals.md`). A command off the list runs there only when R28.6
    would allow it, or when the owner said yes to this request
    (`remote_control_may_run_more`);
  - every program started is started on behalf of `remote-control`
    (`spec/security/broker.md`);
  - every kill-ring entry the command adds or lengthens is a remote one, kept in the kill
    ring and never written to the pasteboard. An owner's kill that lengthens a remote entry
    leaves it remote.
- **R30.** Asking the owner:
  - when no window is up (`set_remote_control_window(false)`, the default), the request
    MUST be answered `no-window` at once. The shell MUST say a window is up when it opens a
    visible one, and that none is when it starts to quit (`finish`) or no frame is left;
  - otherwise the request waits, with a deadline 60 s later. Its question is opened when
    no remote-control question is open, no prompt is open and no keys are pending. It is
    an owner-only prompt whose candidates are exactly `no` (`refuse it`) and `yes` (`allow
    it this once`), with require-match. Its text is `Remote control wants to run NAME
    ARGS... (EFFECT). Allow it? `, or for keys `Remote control wants to type KEYS, which
    runs NAME (EFFECT). Allow it? `;
  - `yes` MUST let the request run. From then on the request counts as approved for the
    nested checks of R29. Any other answer MUST give `declined`. If the question's
    minibuffer goes away unanswered (`C-g`, or another prompt replaces it), the answer is
    `declined`. If the deadline passes, the prompt MUST be aborted and the request
    answered `timeout`;
  - no answer is remembered beyond the request: the next request is asked again.
- **R31.** A command handed on MUST be answered within 60 s of the hand-off. If it is not,
  the request is answered `timeout` (`the command ran too long and was cancelled`), and
  the session is told to cancel it (`RemoteWork::Cancel`). A Lisp command that goes on in
  the background (`RemoteRan::Background`) is answered when it ends (R22/R23), unless that
  deadline passes first.

### `keys`

- **R32.** Parameters: `keys` (a string, trimmed, in the key syntax of
  `docs/reference/protocol.md` section 10). A string that does not parse makes the
  request `bad-request`.
- **R33.** The keys are fed one at a time, each as `RemoteWork::Key`. Before each key:
  1. an owner-only question open → `busy`; a foreign prompt open → `busy`;
  2. if the current buffer is a terminal or a page, the owner is asked (`Remote control
     wants to type KEYS into a terminal|a page. Allow it? `) unless `external` is granted;
  3. otherwise the command that the pending keys plus this key are bound to is looked up.
     None (a prefix, or unbound) means the key is fed without a check. `exit-minibuffer`
     while a prompt this request opened is open is fed without a check. Any other command
     goes through R28.6–7, with the question naming the keys.

  Once the owner has said yes to a request, his yes lifts 2 and 3 for the key it was
  asked about; 1 is made again before it is fed (R92).
- **R34.** After each key, a prompt that is open and that was not open before the key is
  recorded as the request's own. A key that fails ends the request with its failure, the
  message prefixed `key N: ` (N counts from 1), and R23 applies.
- **R35.** When a prompt that the request's keys accepted is to run a command:
  - if that command is a remote-control setting change or an evaluating command, the key
    fails `not-allowed`;
  - if R28.6 allows the command, it runs;
  - otherwise the key's outcome is reported as having run `exit-minibuffer`. Once the
    prompt is gone, the command is checked by R28 and asked about. On `yes` it runs, and
    the remaining keys go on. Any other outcome ends the request.

  When every key has been fed, the request is answered as in R22. Each key is its own undo
  step.

### `eval`

- **R36.** Parameters: `code` (a string, required).
- **R37.** At take-up, these checks are made in order: reads off → `reads-off`; a foreign
  prompt open and no owner-only question open → `busy`; an owner-only question open →
  `busy`; no command `remote-control-eval` registered (no Lisp runtime) → `no-lisp`.
- **R38.** The core draws a nonce as in R5 (64 hexadecimal characters). It hands the
  session `remote-control-eval` with the arguments `(SERIAL NONCE CODE CAPABILITIES)`,
  where CAPABILITIES is the list of granted capability names, and serving is marked
  (R29).
- **R39.** `remote-control-eval` MUST refuse (`effect-denied`) when the running invoke
  serves a Lisp command's `run-command`. It MUST refuse (`bad-input`) unless its
  arguments are exactly a non-negative integer, a string, a string and a list of strings.
- **R40.** `remote-control-answer SERIAL NONCE VALUE OUTPUT` (all four required, of those
  types, else `bad-input`) MUST be accepted only when request SERIAL is running and was
  given that nonce (compared by `constant_time_eq`). It is refused `effect-denied`
  otherwise. The request is answered `{"value": VALUE, "output": OUTPUT}` once the command
  ends. A command that ends without an accepted answer gives `eval-error` (`the evaluation
  gave no answer`).
- **R41.** The Lisp half (`lisp/init/remote-control.rkt`):
  - **Reading.** The code is read as control Lisp with `read-accept-reader` and
    `read-accept-lang` off. Code that has no forms is `eval-error` with the message
    `remote:1: nothing to evaluate`.
  - **Namespace.** The code is evaluated in one namespace that lives as long as the
    runtime does and requires `control`. That namespace is not the owner's.
  - **Principal.** The code runs as the principal `remote-control`, confined (it may not
    define commands, keys, hooks, settings, modes or packages) and under the runtime's
    guard (`spec/security/broker.md`). The guard's blankets are `net` when `network` is
    granted and `file` when `files` is granted.
  - **Requires and exit.** A `require` of a file path, or of a `file` or `submod` form
    without a source, is refused. `exit` is refused.
  - **Output and limits.** Output and error output are captured. The evaluation runs
    under a custodian of its own with a memory limit of 268,435,456 bytes (when the
    runtime supports limits). The custodian is shut down afterwards.
  - **Value.** The value is printed on the principal's thread. Zero values print as `no
    values`, all-void values as `#<void>`, and other values each with `~v`, joined by
    spaces. The value and the output are each cut to 262,144 characters, with `...`
    appended when cut.
  - **Errors.** An error is `eval-error` with the message `remote:LINE: MESSAGE`, where
    LINE is the 1-based line of the failing form.
- **R42.** A `run-command` from `eval` is held to the class `reversible` (a stronger
  class is lowered to it), unless `external` is granted. A program that `eval` starts
  needs the principal's `process` grant (the `processes` capability is a blanket one).
  Without the grant, the owner is asked as for a guarded package (`no`, `once`, `always`),
  and the evaluation waits for his answer.
- **R43.** The log MUST record an `eval`'s error by its kind only, and the code by its
  length in characters (R63).

### `open`

- **R44.** Parameters:
  - `path` is a non-empty string, used as given when absolute. When it is relative, `cwd`
    MUST be an absolute string and the path is `cwd` joined with `path`. A relative `path`
    without a `cwd` is `bad-request`, and so is a `cwd` that is not absolute;
  - the path is normalised lexically, so `..` and `.` are resolved by name and no link is
    read;
  - `line` and `column` are absent, `null`, or integers ≥ 1. `column` without `line` is
    `bad-request`. Anything else is `bad-request`.
- **R45.** At take-up:
  1. an owner-only question open → `busy`; any prompt open → `busy`;
  2. the path's metadata, read through the broker's file access: kind *other* (a FIFO, a
     device, a socket) → failure, nothing read; not found → failure, no buffer made; any
     other error → failure;
  3. code is held (R49) from this point, before the visit;
  4. a directory is opened as `find-file` opens one (dired). A file is visited
     (`Editor::visit_file`) and made current in the selected window. If no buffer visited
     that file before, the buffer becomes held (R48);
  5. with `line` L and optional `column` C, point is set to `min(line_start(L−1) + (C−1),
     line_end(min(L−1, last line)))`, in characters. `line_start` clamps L−1 to the last
     line, C−1 is 0 when there is no column, and the addition saturates;
  6. the front end is asked to bring edom forward (`take_raise_request` becomes true), the
     echo area says `Opened PATH for remote control`, and the answer is `{}`.
- **R46.** `open` MUST NOT ask the owner, and it does not run while serving: the visit is
  the owner's, as his `find-file` would be, subject only to R45 and R48–R49.
- **R47.** For every failure of R45 except `busy`, the client MUST be answered `file-error`
  with the fixed message `PATH could not be opened in edom (not there, not a file or a
  directory edom shows, or not readable as text)`, where PATH is the normalised path. The
  log keeps the real kind and message.
- **R48.** A held buffer works as follows:
  - its `find-file-hook` is not run;
  - it is not a recent file;
  - the language client does not attach it, and direnv's post-command load skips it.

  When the owner runs an outermost command that is not for remote control, not for an
  acting principal and not for Lisp, three things happen. Held buffers that no longer
  exist are forgotten. If the current buffer is held, it stops being held, is noted as
  opened (a recent file), and its `find-file-hook` runs. Code stops being held (R49).
- **R49.** While code is held, every `ProcessCommand` that declares
  `runs_code_from(DIR)` MUST be refused with `Denied` at the choke point (`PROG would run
  code from DIR for remote control's open: it waits for your next command in edom`), in
  every copy of the process access, whoever starts it. The flag is cleared only by R48.

### `query`

- **R50.** Parameters: `name` (a string, required), plus that query's own parameters
  (strings). The queries and their results are below. Positions are characters (0-based).

  | `name` | Parameters | Result |
  |---|---|---|
  | `buffers` | | `[{"id", "name", "file" (string or null), "modified", "current"}]` |
  | `buffer` | `buffer` (name; the current buffer when absent) | `{"id", "name", "file", "modified", "text", "concealed", "point", "point-max"}`; `text` is `null` and `concealed` is `true` for a concealed buffer (SEC-0093) |
  | `settings` | | `[{"name", "type", "value", "doc"}]` for the core's settings, then each package's settings by full name |
  | `setting` | `setting` (full name) | `{"name", "value"}` |
  | `commands` | | `[{"name", "effect", "doc", "package"}]` |
  | `packages` | | `[{"name", "kind", "version", "summary", "enabled", "error"}]` |
  | `describe-key` | `key` | `{"key", "command", "layer", "effect", "doc", "source", "package", "text"}`, or `null` when unbound |
  | `describe-command` | `command` | `{"name", "effect", "doc", "source", "package", "keys": [{"layer", "key"}]}` |
  | `describe-setting` | `setting` | `{"name", "text"}` (what `describe-variable` shows) |

  Errors: an unknown `name` → `unknown-query`. A required parameter that is missing or not
  a string → `bad-request`. An unknown buffer → `unknown-buffer`. An unknown command →
  `unknown-command`. An unknown setting (`setting` or `describe-setting`) → `bad-request`
  (`no setting NAME`). A `key` that is not a key → `bad-request`. A query never asks the
  owner.

### `subscribe`, `unsubscribe` and the events

- **R51.** `subscribe`: when `events` is absent, it means all five events. When `events`
  is present but not an array, the request is `bad-request`. An element that is not one
  of the five names (a non-string included) makes the request `unknown-event`. The events
  are added to the connection's set, and the answer is `{"events": [the connection's set
  now]}`. When a subscription adds `buffer-changed` to a set that did not have it, the
  connection's last-told revision of each buffer is set to that buffer's current
  revision.
- **R52.** `unsubscribe` parses `events` as in R51, except that absent means remove all.
  It answers in the same way as R51. Events of the removed kinds still queued for the
  connection and not yet written MUST be dropped before the answer is queued: the writer
  sends answers ahead of events, so an event queued before the `unsubscribe` could
  otherwise reach the client after its answer. Dropped this way they take no `seq` and
  are not counted as `dropped` (R57): the client asked to hear no more of them.
- **R53.** At each look, while some connection subscribes, the editor compares its state
  with the state it saw at the previous look. It queues events per connection in this
  order:
  - `command`, one per outermost command since the previous look (at most 256 per look),
    `{"command": NAME}`;
  - `buffer-changed`, per connection subscribed to it, one per buffer whose revision now
    differs from the one last told to that connection. Its data is `{"buffer": NAME, "id",
    "rev": NOW, "since": LAST_TOLD or null, "length": LENGTH_IN_CHARACTERS}`, and NOW
    becomes the last-told revision;
  - `message`, one per message said since the previous look (at most 256 per look). If
    the echo area's text differs from the previous look's and either no message was said
    or the echo area is now clear, one more event carries the current text, or `null`;
  - `mode-line`, when it differs: `{"buffer", "mode", "modified", "read-only", "line"
    (1-based), "column" (0-based, characters)}` of the main buffer;
  - `prompt`, when it differs: `{"open", "prompt", "input"}`. `input` is `null` when the
    prompt is secret or none is open.
- **R54.** The events are worked out between frames. The editor MUST NOT wait for a
  client in order to queue an event.
- **R55.** Subscriptions belong to the connection and end with it.
- **R56.** Every event queued for a connection, or dropped, MUST take the next number of
  that connection's counter, which starts at 1. Queued events carry that number as `seq`.
- **R57.** At most 256 events wait per connection. An event that would exceed that is
  dropped. Once fewer than 256 wait, the line `{"event": "dropped", "data": {"count":
  DROPPED_SINCE_LAST_NOTICE, "last": SEQ_OF_LAST_DROPPED}}` (no `seq`) is written before
  any further event. Answers are never dropped for events (R17).

### `cancel`

- **R58.** Parameters: `id` (any JSON value, required, else `bad-request`).
- **R59.** `cancel` looks for the first unanswered request of the same connection whose
  `id` equals the given value. When it finds one:
  - if that request's question is open, the question is taken away (the prompt aborted);
  - if its command is running, the session is told to cancel it;
  - the jobs its command started are cancelled (decision 0102);
  - it is answered `cancelled`.

  `cancel` itself is answered at once, with `{"cancelled": true}` when it found a request
  and `{"cancelled": false}` when it did not. It is logged as `cancel ID => ok`, or as
  `=> nothing to cancel`.
- **R60.** The `id`s are compared by JSON equality, so `1` and `"1"` differ and a
  `cancel` with `id` `null` matches a request that had no `id`. Only the requests of the
  connection that sent the `cancel` are searched.
- **R61.** A request that is taken up as `cancel`, or as the reader's end, outside these
  paths is answered `bad-request` (`not a request`).
- **R62.** A request of a connection that is gone (R10) is stopped as in R59 but not
  answered. It is logged `dropped: the client went`.

### The log

- **R63.** Every answered request MUST append one line to `*remote-control*`. The line is
  `TIME  METHOD SUMMARY  => OUTCOME`, where:
  - TIME is local time, `YYYY-MM-DD HH:MM:SS`;
  - METHOD is left-aligned in 7 columns;
  - OUTCOME is `ok`, `KIND: MESSAGE` with line breaks turned to spaces, or for `eval` only
    `KIND`;
  - SUMMARY is:
    - nothing for `version`;
    - the query name for `query`;
    - for `run`, the command, followed by `(N arguments)` when there are arguments;
    - for `eval`, `(N characters of code)`;
    - for `keys`, `(N keys)`;
    - for `subscribe`, the event names;
    - for `unsubscribe`, `all` or the event names;
    - for `open`, the path, followed by `:LINE` when a line was given.

  Keys, code and arguments MUST NOT be logged (SEC-0097). The buffer keeps the last 2000
  lines.

### The edit server

- **R64.** `Editor::start_edit_server(PATH)` MUST listen on the Unix socket at PATH as R4
  says (refused when in use, mode 0600 from the moment it can be reached), make a new token
  of 32 random bytes in hex and write it to `edit.token` beside the socket (mode 0600,
  `O_EXCL` after removing an old one; `EDIT_SERVER_TOKEN`), SEC-0111. It returns once a
  thread accepts. The shell puts
  the socket in one of two places:
  - `$TMPDIR/edom-edit/edit.sock` when terminals outlive edom (an `edom-ptyd` is in use),
    that directory is private (R3's test) and no server answers there;
  - otherwise a fresh directory `$TMPDIR/edom-PID-HEX`, made with mode 0700 and removed
    at exit.

  Bench runs start none.
- **R65.** Each connection is checked:
  - the peer's uid MUST equal edom's uid. Otherwise the connection is answered
    `{"ok":false,"message":"refused: WHY"}` and closed;
  - at most 8 connections are served at once. The one beyond that is answered
    `refused: 8 clients are waiting already`;
  - a connection that sends nothing for 10 s is closed without an answer;
  - a request line, its newline included, MUST be at most 65,536 bytes. A longer one is
    answered `request refused: longer than 64 KiB` without reading more.
- **R66.** A connection carries exactly one request line and gets exactly one answer line,
  `{"ok": true}` or `{"ok": false, "message": M}`. Every request MUST carry the server's
  token as a top-level string `token`, compared in constant time; a request without it, or
  with another, MUST be answered `refused: no token, or not this edom's` and nothing done
  (SEC-0111).
- **R67.** Parsing: a request with a member `open` is a forwarded launch (R73). Otherwise
  `files` MUST be a non-empty array, and each element MUST have a `path` string that is
  absolute. An element's `line` is used when it is an unsigned integer and is otherwise
  ignored. A top-level `terminal` is used when it is an unsigned integer. Every failure
  is answered `bad request: ...`.
- **R68.** For an edit request:
  - the window is chosen. It is the window that shows the terminal whose serial is
    `terminal`, or else the selected window. It is selected when no prompt is open;
  - each file is visited in order. A file with `line` L gets point at the start of line
    `min(L−1, last line)`, where L = 0 counts as 1;
  - if any visit fails, the buffers this request made so far MUST be removed, the client
    is answered with the error's message, and the echo area shows it.
- **R69.** On success, the first file's buffer is shown, and it is put in evil's normal
  state when evil is on. The echo area says `Editing PATH[ and N more] for a program: C-c
  C-c or Z Z when done, C-c C-k or Z Q cancels`. The others wait their turn (R72).
- **R70.** Every buffer of a waiting edit request is an edit-client buffer, and the
  layers `edit-client` and `edit-client/normal` apply in it. Its text column defaults
  to left alignment while the request is open.
- **R71.** Modes of an edit-client buffer:
  - a file named `COMMIT_EDITMSG` keeps its language, or gets Markdown when it has none,
    and gets the input method `edit-server-input-method` names;
  - any other file with no language, or with Markdown, gets Markdown, that input method,
    and `auto-fill`;
  - a code file is left as it opened.
- **R72.** Finishing:
  - `server-edit` in a buffer that is not an edit-client buffer fails `edit-server-error`
    (`No client waits for this buffer`). Otherwise it saves a modified buffer (a save
    failure leaves it unfinished) and finishes it;
  - `server-edit-abort` finishes the buffer as cancelled, without saving;
  - killing the buffer any other way finishes it, not cancelled.
  - after `server-edit` or `server-edit-abort`, if the buffer is current, the next
    unfinished buffer of the same request is shown, or else the terminal. A buffer the
    server made is removed. The echo area says `Done` or `Cancelled`;
  - when the last buffer of a request is finished, the client MUST be answered: `{"ok":
    false, "message": "cancelled"}` if any buffer was cancelled, else `{"ok": true}`;
  - if the editor goes away first, the answer is `{"ok": false, "message": "edom quit
    before the file was finished"}`.
- **R73.** Forwarded launches (decision 0036):
  - **Request.** `open` is an object with optional members `files` (absolute paths),
    `urls` (each starting `http://` or `https://`, case-insensitively) and `frame` (a
    boolean). It is answered `{"ok": true}` as soon as it is queued;
  - **Raise.** The editor then asks to be brought forward (`take_raise_request`);
  - **Frame.** With `frame`, the editor makes a frame when no prompt is open. When a
    prompt is open, it says `Another launch of edom asked for a frame: answer the prompt
    first` and opens nothing;
  - **Files and URLs.** While a prompt is open, nothing is opened, and the echo area says
    how many items were left. Otherwise each file is opened with `Editor::open_file` and
    each URL with `browse-url-new-buffer`, and the echo area reports the count or the last
    failure. `forward_to_running` waits at most 10 s for the write and for the answer, and
    succeeds only on `"ok": true`.
- **R74.** Each terminal started after `set_terminal_editor(Some(E))` is given `EDITOR`,
  `VISUAL` and `EDOM_EDITOR` set to `E.client`, `EDOM_EDIT_SOCKET` set to `E.socket`,
  `EDOM_EDIT_TOKEN` set to the server's token once it listens, and
  `EDOM_TERMINAL` set to its serial. A zsh is started with `ZDOTDIR` at `E.zsh_shim` and
  the user's own `ZDOTDIR` in `EDOM_USER_ZDOTDIR`. The shim's `.zshenv` restores
  `ZDOTDIR` (or unsets it), sources the user's `.zshenv`, then sets `EDITOR` and `VISUAL`
  to `EDOM_EDITOR`. An interactive shell sets them once more before its first prompt.
- **R75.** `edom-edit`:
  - **Socket and arguments.** It reads `EDOM_EDIT_SOCKET`, which must be non-empty, else
    it exits 1. It sends the token of `edit.token` beside the socket when that is a plain
    file (a link is not followed) with no `0o077` bit, else `EDOM_EDIT_TOKEN`; with neither
    it exits 1. `forward_to_running` sends the file's token, refusing a link, a file of
    another user's or one others may read. `EDOM_TERMINAL` is optional and is used when it parses as an unsigned
    integer. Each `+LINE[:COL]` sets the line of the next FILE only, and the column is
    ignored. A relative FILE is joined to the working directory without normalisation. A
    path that is not UTF-8, or a `+` argument that is not a number, is an error, and so is
    an empty file list;
  - **Exit status.** It exits 0 when the answer has the member `"ok": true` (R78), and
    exits 1 otherwise, printing the message;
  - **Help.** `-h` and `--help` print the usage and exit 0.
- **R76.** `edom-ctl`:
  - **Directory.** It uses `--dir D`, else `$EDOM_CTL_DIR`, else `$TMPDIR/edom-ctl`. It
    refuses the directory unless the directory, without following a link, is a directory
    with no bit of `0o077`, and `ctl.token` exists and has the same owner uid as the
    directory;
  - **Requests.** It sends one request with `id` 1 and `api` 4. `watch [EVENT...]` sends
    `subscribe` and prints every line that follows. `run` arguments `#t` and `#f` become
    booleans, an i64 becomes an integer, and anything else a string. `query NAME
    KEY=VALUE...` sends string parameters;
  - **`open` arguments.** `open` takes either `FILE` or `+LINE[:COL] FILE` and always
    sends `cwd`. `FILE:LINE[:COL]` (a trailing `:` dropped) is split at the last colons
    followed by integers ≥ 1, unless a file of the whole name exists relative to the
    working directory;
  - **Exit status.** It exits 0 when the request was done, 1 when edom refused it or the
    command failed (`KIND: MESSAGE` on stderr), and 2 for a usage error, an unreachable
    edom, or no arguments.
- **R77.** (SEC-0111) A forwarded launch's files (R73) and an edit request's files (R68)
  MUST be visited as `open`'s are (`Editor::visit_held`, `open_held`): code is held from
  before the visit (R49), and a buffer the visit makes is held (R48) until the owner acts
  in it; a directory opens as `find-file` opens one, with code held.
- **R78.** `edom-edit` MUST take an answer as success only when the answer object has the
  member `"ok"` with the value `true` at its top level: text inside a string (a message
  quoting a path that holds `"ok":true`) or a member of a nested value MUST NOT count.

### Bounds (hardening, 2026-11-21)

- **R79.** *Pipeline count.* A connection's count of waiting requests (R18) MUST be the
  number of its requests that the listener handed to the editor and that are not yet
  answered or dropped. An answer the listener writes itself (`busy` of R18, `too-large`,
  `unauthorized`, `stopped`) MUST NOT change that count. Hence at most 64 requests of one
  connection, and at most 8 × 64 = 512 requests of all, are held by the editor at once,
  each at most 1,048,576 bytes.
- **R80.** *Answers waiting.* At most 128 answers (R10) and 256 events (R57) wait per
  connection. The 129th answer closes the connection: it is not queued, the writer stops,
  and R62 applies to the connection's other requests.
- **R81.** *Threads.* Remote control runs at most 1 listener thread, 8 reader threads (256
  KiB stacks) and 8 writer threads (256 KiB stacks), plus one sleeping timer thread per
  open question (R30), so at most 512. The edit server runs at most 1 listener thread and 8
  client threads (128 KiB stacks). A thread that cannot be spawned MUST cost only its
  connection: the connection is closed without an answer and its slot (R9, R65) is freed.
- **R82.** *Socket path length.* A socket path, and the temporary path it is bound at
  (`DIR/.bPID-N/s`, `edom_terminal::bind_private_socket`), MUST fit `sun_path` (at most
  103 bytes on macOS). A directory too long for that makes the start fail
  (`remote-control-error`, or the edit server's start error) and nothing listens.
- **R83.** *Token.* The server's token is exactly 64 lowercase hexadecimal characters
  (R5). A request whose `token` is not a string counts as the empty string. A token of any
  other length MUST be refused without comparing bytes (`constant_time_eq` compares lengths
  first). The server keeps its token in memory and MUST NOT read `ctl.token` or `edit.token`
  back: changing, replacing or removing either file after the start changes nothing the
  server accepts. A token changes only when its server starts again (R5, R64).
- **R84.** *Token file creation.* The token file MUST be created only by
  `O_CREAT|O_EXCL` (`create_new`) with mode 0600 after the old one is removed. If anything
  (a file, a link) appears at the path between the removal and the creation, the creation
  fails and so does the start; a token is never written through a link.
- **R85.** *Directory and socket races.* R3's check is made once, at the start, on DIR
  itself without following a link (`check_private`); the components above DIR are not
  checked. The socket is bound inside a fresh 0700 directory made by exclusive creation,
  set to 0600 there, and renamed onto `DIR/ctl.sock`, so at no time is a socket of edom
  reachable with a mode wider than 0600. A change made to DIR after the start by a process
  of the same uid is outside this file's model (`spec/security/principals.md`, the local
  process).
- **R86.** *What an unauthenticated line can do.* A line without the right token MUST
  produce nothing but one of: `bad-request` (not JSON, D10), `unauthorized` (then the
  connection ends), `too-large`, `stopped`, and at most two log lines. It MUST NOT be taken
  up as a method, open a question, change a setting or reach any command.
- **R87.** *Request sizes inside a request.* No member has a limit of its own beyond the
  line's 1,048,576 bytes: `keys` is at most that many bytes of key syntax, `code` that many
  characters, `args` nested as deep as JSON allows (`serde_json`'s recursion limit of 128,
  past which the line is `bad-request`). An `open` path is at most the line; one longer than
  the file system's `PATH_MAX` (1024 bytes on macOS) is a failure of R45.2 (`file-error`).

### Error paths

- **R88.** Every answer a client sees MUST have one of the kinds of section 6, and every
  request MUST be answered exactly once, or dropped as R62 says. Once a request is answered
  (`cancelled`, `timeout`, `stopped`, `declined`), a later report of its work
  (`remote_control_ran`, `remote_control_key_fed`, `remote-control-answer`) MUST be ignored:
  no second answer, no second log line. The work's effects stay; nothing is rolled back.
- **R89.** While reads are off, an answer's message MUST be either fixed text or text
  that quotes only what the client sent (its path, command name, keys, id or method name).
  This holds for every kind, including refusals the listener makes. (Generalises R23 and
  R47.)
- **R90.** If no nonce can be drawn for an `eval` (the random generator fails), the
  request MUST be answered `eval-error` (`the system's random generator failed`) at that
  take-up. It MUST NOT be left waiting to be taken up again. (D12)
- **R91.** A failure to write a refusal from the listener's thread (R8, R9) MUST NOT stop
  the listener, and the listener MUST NOT wait on a refused client: its one line is written
  with the write timeout of R10 or not at all. An error from `accept` (for example
  `EMFILE`) MUST NOT make the listener spin: it waits at least 10 ms before accepting
  again. (D13)

### Ordering and concurrency

- **R92.** *A yes approves the effect, not the moment.* The owner's yes (R30) lifts only
  R28.6–7 and R33.2–3 for that request. The checks for an owner-only question and for a
  foreign prompt (R28.4–5, R33.1, R37) MUST be made again at every hand-off of the request,
  after the yes and before each of its remaining keys.
- **R93.** *Check and use in one step.* Apart from R92's case, the checks of a take-up and
  the hand-off of its work MUST happen in the same call of `remote_control_next`, and the
  session MUST run that work before it reads another key of the owner's.
- **R94.** *No buffer is bound to a request.* `run` and each key act in whatever buffer
  is current when that work is handed on. A buffer killed while a request waits changes
  nothing of the request; a buffer id is never reused (`spec/core/tree.md#R2`), so a held
  buffer that was killed cannot be confused with a new one.
- **R95.** *Settings are read at each take-up.* `remote-control-methods`,
  `remote-control-reads` and `remote-control-grants` are read at each take-up and, for
  R22–R24, when the answer is made, never at connect time. A change does not recall work
  already handed on.
- **R96.** *Stopping mid-request.* When the server stops (R6), an open remote-control
  question MUST be taken away (the prompt aborted) as R59 takes it away, and work already
  handed on runs to its end as remote control's (serving), its outcome then ignored (R88).
  The held buffers and the code-held flag MUST NOT be cleared by a stop. (D15)
- **R97.** *Cancel races.* A `cancel` read after its target was answered finds nothing
  (`{"cancelled": false}`). A `cancel` of a request whose Lisp command runs in the
  background makes the session cancel that invoke (`RemoteWork::Cancel`) before it hands
  on any other work of that look.

### The hold, as a state machine

- **R98.** Each buffer is in one of three states for the hold: *not held*, *held*, or
  *gone*. The flag *code held* is on or off. The transitions are exactly these:
  1. a visit for someone other than the owner (`visit_held`, `open_held`: remote
     control's `open`, an edit request, a forwarded launch's file) turns code held on
     before the visit, whatever the visit's outcome (D6), and turns a buffer it creates
     from not held to held;
  2. the owner's outermost command (not serving, not for an acting principal, not for
     Lisp) turns code held off, makes the current buffer not held if it was held (its
     deferred `find-file-hook` then runs as his, and it becomes a recent file), and
     forgets held buffers that are gone;
  3. nothing else changes either: not a client's request, a guarded package, a timer, a
     hook, the Lisp runtime, the edit server, a forwarded launch, a stop (R96), a restart
     of the Lisp runtime, or a command edom runs itself while handling one of these. (D16)
- **R99.** While a buffer is held, no feature may start for it a program that declares
  `runs_code_from` (a language server, direnv, `jj` or `git` for the mode line, a
  project's build), whether or not code is held. Each feature MUST check
  `remote_control_holds` before starting such a program for a buffer.
- **R100.** A held buffer MUST NOT become the owner's by being saved in the session and
  restored: it is left out of the session file.
- **R101.** The read of a file for `open` (and for R77's visits) MUST NOT block on a file
  that became a FIFO or a device after R45.2's look: the read opens without blocking and
  checks the kind of what it opened (`RealFs::read`, `spec/core/files.md`), and such a file
  is a failure of R45 (`file-error`).

### What remote control never does

- **R102.** Whatever `remote-control-grants` holds and whatever the owner answered, a
  client MUST NOT:
  1. run a command for which `command_evaluates` holds, by name, key or accepted prompt
     (R28.2, R35);
  2. change a setting of the package `remote-control` (R25);
  3. answer, type into or take away an owner-only question, or any prompt it did not open
     (R28.4–5, R33.1, R92);
  4. read edom's state while reads are off (R21–R24, R89);
  5. write the system pasteboard (R29);
  6. be given an `always` grant: its questions offer only `no` and `yes` (R30), and its
     own `eval` is asked about programs as a guarded package is, by the owner's keys only
     (R42, `spec/security/grants-trust.md`);
  7. run code as the owner: its `eval` runs as `remote-control` under the guard (R41), and
     a project's code it would cause to run waits for the owner (R98–R100).
- **R103.** *Guard-only.* Of R41's limits, these are enforced only by the in-process
  Racket guard and inspector (`spec/security/broker.md`), not by an operating-system
  boundary (the sandbox of SEC-0108 is still to come): `eval`'s file and network access, its
  refused requires and `exit`, its confinement from defining commands, keys, hooks,
  settings, modes and packages, and its memory limit. A guard escape gives a client the
  Lisp runtime's rights (the owner's). R28, R42's class hold (`remote_control_caller`), the
  process choke point, the nonce check (R40) and R25 are enforced in the core and hold even
  then.
- **R104.** *The eval namespace is shared by clients.* The namespace of R41 is one for
  all connections and evaluations while the runtime lives: what one client defines a later
  client sees. It MUST NOT be the owner's or any package's namespace, and it is dropped
  when the runtime restarts.

### Text a client chooses

- **R105.** Text that the client chose and that the log (R63) or the echo area shows (the
  `open` path, a `run` command name, the `method` of a refused line, a `cancel` id, the
  edit server's and a forwarded launch's paths) MUST have line breaks (U+000A, U+000D,
  U+0085, U+2028, U+2029), the other C0 and C1 controls and the bidirectional controls
  (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069) replaced by U+FFFD, so that one
  request writes exactly one log line and cannot forge another. (D19)
- **R106.** The owner's question (R30, R33) MUST show the client's arguments and keys with
  R105's replacement and cut to at most 200 characters (then `...`), so that the command's
  name, its effect class and `Allow it?` are always shown and are never the client's text.
  (D20)

### Edit server: bounds, errors, reach

- **R107.** An edit request MUST name at most 64 files, and a forwarded launch at most 64
  files and URLs together (`EDIT_ITEM_LIMIT`); a request naming more is refused whole
  (`bad request: more than 64 ...`) and nothing of it is opened. All of a request's items
  are visited in one `edit_server_poll` on the editor thread.
- **R108.** A forwarded launch's URLs open in the default profile's pages, with its site
  data, without a question. Anything holding the edit server's token can therefore make
  edom load any `http:` or `https:` URL as the owner's browser would. A URL with another
  scheme is refused (R73).
- **R109.** A token file read by a client (`read_edit_server_token`, `edom-ctl`,
  `edom-edit`) MUST be refused, with no token sent, when it is a link, is not a regular
  file, or has a bit of `0o077`. `read_edit_server_token` also refuses a file of another uid
  and a token longer than 128 bytes. (`edom-edit` and `edom-ctl` compare the file's owner
  with the owner of the directory holding it, not with the current user: D8. Both check
  the path and then read it again, following a link: R118, D29.)
- **R110.** A token is good only for the server that made it. When the server is gone,
  the token file may stay (in `$TMPDIR/edom-edit/` when terminals outlive edom), and a
  client that sends it reaches nothing or is refused by the next server.

### Hardening, second pass (2026-11-21)

#### The hold across the parts (stated here once)

- **R113.** *The hold's lifetime, for every part.* This file is the one statement of what a
  held buffer (R48) means outside remote control; the other parts cite it rather than
  restate it. While a buffer is held:
  1. **files** (`spec/core/files.md`): saving, reverting and auto-revert work as for any
     buffer and MUST NOT end the hold; a revert or auto-revert of a held buffer MUST NOT
     run its `find-file-hook` or note it as a recent file. Killing it makes it *gone*
     (R98); a later buffer for the same file is a new buffer (`spec/core/tree.md#R2`) and is
     held only if a visit of R98.1 made it;
  2. **session** (`spec/core/session.md`): R100;
  3. **version control, language servers, direnv, builds** (`spec/packages/vc.md`,
     `spec/packages/lsp.md`, `spec/packages/envrc.md`): R99, checked for the buffer the
     program would be started for, at the moment it would start, whether or not code is
     held;
  4. **mode hooks**: the owner's Lisp `MODE-hook` handlers run for a held buffer (they are
     his code, not the project's), but nothing they or a use-package `#:hook` pair run for
     it counts as the owner's command (R114);
  5. **the answer**: no request waits on a hold, so killing a held buffer answers nothing
     and changes no request (R94).
- **R114.** *Only a command the owner chose ends a hold.* R98.2's "the owner's outermost
  command" MUST mean a command that a key, click or menu item of the front end started
  (or `M-x` from one), not work that edom runs itself at depth 0 later: a use-package lazy
  call (`#:commands` or a `#:hook` pair, `Editor::run_lazy_call`), keys read again after a
  package's keymap arrived (`Editor::take_replay_keys`), a forwarded launch's URL (D16), or
  a command rerun after a trust answer. Such work MUST NOT turn code held off and MUST NOT
  make the current buffer the owner's. (D25)
- **R115.** *Deferred work keeps its requester.* A lazy call queued, or a key left
  waiting for a package's keymap, while a request is served MUST either run later as that
  request's work (serving marked, R29's checks) while the request is still unanswered, or
  be dropped when the request is answered. It MUST NOT run later as the owner's. The same
  holds for an acting principal; the general rule is
  [principals#R49](../security/principals.md#R49), this one is its case for remote control. (D26)

#### Keys between a client and the owner

- **R116.** *A request's keys never outlive it.* When a `keys` request is answered or
  dropped (any outcome: done, failed, `busy`, `declined`, `timeout`, `cancelled`,
  `stopped`, the client gone), the pending key sequence MUST be cleared if it holds a key
  of that request, and a keymap wait (`keymap_wait`) begun by one of its keys MUST be
  dropped. A key of the owner's MUST NOT complete a prefix a client left, and a client's
  key MUST NOT complete a prefix the owner typed: a key handed on while pending keys that
  are not the request's own wait is answered `busy`. (D27)
- **R117.** *A switch is not consent.* A held buffer that `open`, an edit request or a
  forwarded launch made current MUST NOT become the owner's (R98.2) through a key read
  less than the question delay (`spec/security/grants-trust.md#R27`, 500 ms in the app)
  after it was made current: the key runs, and the buffer stays held, so that a key the
  owner typed for the buffer he was in does not hand a project's code a start. (D28)

#### Token files, read by clients

- **R118.** *Check what is read, not the path.* A client reading a token file
  (`edom-ctl`, `edom-edit`, `read_edit_server_token`) MUST open it without following a
  link (`O_NOFOLLOW`) and make R109's checks on the file it opened (`fstat`), so that a
  link put at the path between the check and the read is not followed. (D29)

### Hardening, third pass (2026-11-22)

- **R119.** *A question asked while edom is in the background.* The owner's `Allow it?`
  question (R28) is a question only he answers and is held to
  [grants-trust](../security/grants-trust.md#R49): keys typed less than the question delay
  after edom became active, its frame key or the machine woke are ignored. A client acts
  while the owner works in another app (that is what it is for), so the question is
  usually opened in the background, and `y RET` typed on coming back would allow it.
  (grants-trust D17.)
- **R120.** *A held buffer's switch delay is the same clock.* R117's "made current" and
  R49's moments are both read on the editor's monotonic clock; a held buffer made current
  while edom is in the background MUST count from the moment edom became active, as R119.
  (D31.)
- **R121.** *Remote names.* `open`, an edit request and a forwarded launch of a remote
  file name ([remote-files](remote-files.md#R1)) MUST hold the buffer as a local one is
  held (R98 to R100): no language server, direnv, version control or `find-file-hook` runs
  for it on its host until the owner acts in it ([remote-files](remote-files.md#R128)).

### Hardening, ninth pass (2026-11-24)

- **R122.** *A client's code is the client's for as long as it runs.* Every request the
  Lisp half sends while it evaluates a client's code (R41), whatever carries it (a query
  of the buffer backend, an `ops` batch, `read-from-minibuffer`, `run-command`,
  `process-start`), MUST be answered for `remote-control`, both while the request is
  served (R29) and after `remote-control-eval` has gone on in the background past the
  invoke's budget. A request whose principal cannot be told (no package named, no live
  invoke, serving no longer marked) MUST be answered for nobody (refused), never for the
  owner. Only the plumbing's own `remote-control-answer`, checked by its nonce (R40), is
  exempt.
- **R123.** *A client's key is not the owner's key.* Keys a `keys` request types MUST NOT
  count as the direct effect of the owner's key anywhere that the distinction gates
  something: a connection they make to a host is a background one (`BatchMode`, no
  question of ssh's, [remote-files](remote-files.md#R207)), and a prompt they open is a
  prompt opened by another principal for the typed-ahead rule
  ([minibuffer](../input/minibuffer.md#R76)).

### Hardening, tenth pass (2026-11-24)

- **R124.** *The socket's reads are held to what a principal may read.* With reads on, a
  `query` MUST give a client no more than the rules for other principals let
  `remote-control` read through `eval`, whatever door it uses:
  - `setting`, `settings` and `describe-setting` MUST NOT give the value of
    `last-kbd-macro` ([kmacro](../input/kmacro.md#R124)), nor of a setting that
    [principals](../security/principals.md#R59) refuses to a principal other than the
    owner (one the owner's init files or Lisp define, another package's, a native
    package's). `setting` and `describe-setting` of such a setting are refused
    (`effect-denied`, the message of principals R59); `settings` lists it with
    `"value": null`.
  - `buffer` MUST be refused (`effect-denied`, with
    [browser-security](../web/browser-security.md#R29)'s messages) for a buffer that R29
    counts as a page's reading (a page, its reader, its field-edit buffers) unless
    `remote-control` holds a `page` grant for its host, and always for a page of the
    `private` profile; `buffers` MUST give `"name": null` for such a buffer, since a page's
    buffer is named by its title.
  R50's table is read with these exceptions.
- **R125.** *Events say nothing of a secret being typed.* `buffer-changed` (R53) MUST NOT
  be queued for a concealed buffer: its revision and length are a secret's length and
  keystroke timing ([minibuffer](../input/minibuffer.md#R90)). When the buffer stops being
  concealed its last-told revision is set to its revision then, as R51 sets it for a new
  subscription, so the first event after says nothing of what was typed.

### Step 1 of the permission model (2026-11-25, SEC-0169)

- **R126.** *`eval` runs in a runtime of its own.* A client's code MUST be evaluated in a
  runtime sandboxed as the guarded packages' is, on a connection of its own, every request
  of which is `remote-control`'s ([principals](../security/principals.md#R71)); never in
  the owner's runtime, which no longer loads `init/remote-control`. That runtime MUST
  start only for an `eval` the methods allow (`remote-control-methods` holds `eval`; the
  default does not), at the first such request, which waits for it; a session that cannot
  start one MUST answer `eval` with `no-lisp` ("eval runs in a sandboxed runtime of its own,
  which cannot run: WHY"). Once it ends it is not started again until `restart-lisp`. R122
  holds by construction there: no package name or window decides whose its requests are.
  The `network` and `files` capabilities reach nothing in it (Seatbelt refuses the network;
  files only through elisp-lite's brokered requests), until brokered network
  ([principals](../security/principals.md) D43).

- **R127.** *Remote control's command grant is a handle too.* A `command` grant to
  `remote-control` (`remote-control-grants`, a per-request yes kept) MUST be decided as
  [principals](../security/principals.md#R85) decides a package's: a handle on the owner's
  command as the file that defined it when it was first used, taken back when another file
  defines the name, and decided by `Editor::decide` (principals R90).

## 5. State and persistence

- **On disk, remote control.** `DIR/ctl.sock` and `DIR/ctl.token` exist exactly while the
  server listens. The token file's grammar is `token = 64 * HEXDIG-lower LF`. Nothing else
  is written. Nothing survives a restart: the token, the subscriptions, the held buffers
  and the code-held flag are in memory. A token file that cannot be read gives the client
  an error (`edom-ctl` exits 2), and the server never reads it back.
- **In memory, remote control.**
  - requests by serial, each with its stage (ready, confirm, approved or running), its fed
    key count, its own prompts and its deferred command;
  - connections, each with its outbox, its subscriptions and its last-told revisions;
  - the snapshot of what the previous look saw;
  - the held buffers and the code-held flag.
- **Log.** `*remote-control*` lives in the session, keeps at most 2000 lines, and is not
  saved.
- **The edit server.** Its socket, its token file `edit.token` (0600, new each start) and,
  in the fresh case, its directory, which is removed at exit. The shim directory `zsh/` holds `.zshenv`, which is rewritten at each
  start. In memory it keeps the waiting requests and the edit-client buffers.

## 6. Errors

Remote control's error kinds, as the client sees them:

| Kind | When |
|---|---|
| `bad-request` | not JSON; bad `api`, `method`, `params` or method parameters; `cancel` without `id`; a relative `open` path without an absolute `cwd`; query parameters missing; an unknown setting in a query |
| `unauthorized` | wrong or missing token (R13); a peer of another uid (R8) |
| `unsupported-api` | `api` outside 1–4 |
| `unknown-method`, `unknown-query`, `unknown-event` | the name is not one of the defined ones |
| `too-large` | a line over 1,048,576 bytes |
| `busy` | 8 connections; 64 pending requests; an owner-only question open; a foreign prompt open (`run`, `keys`, `eval`); any prompt open (`open`) |
| `not-allowed` | a method outside `remote-control-methods`; an evaluating command; a remote-control setting; `exit-minibuffer` asked about while a prompt is open (D2) |
| `declined`, `timeout`, `no-window` | the owner's question (R30); a command running past 60 s (R31) |
| `stopped` | the server stopped (R6) |
| `cancelled` | the client cancelled the request (R59) |
| `reads-off` | `query`, `eval` or `subscribe` while reads are off; an `eval` that ends after reads were turned off |
| `eval-error` | the Lisp half failed: `remote:LINE: MESSAGE`; `the evaluation gave no answer`; no nonce could be drawn (R90) |
| `no-lisp` | `eval` without the runtime |
| `file-error` | every `open` failure except `busy` (R47) |
| `unknown-buffer`, `unknown-command` | a query naming a buffer or command that does not exist; `run` of an unknown command |
| a command's own kind (`bad-input`, `read-only`, `search-failed`, ...) or `error` | `run` and `keys` failures (R23) |

The edit server answers only `{"ok": false, "message": M}`. M is one of `bad request:
...`, `refused: ...`, `request refused: longer than 64 KiB`, `cancelled`, a visit's
error message, or `edom quit before the file was finished`. The command error kind of the
edit server is `edit-server-error`. A failed start of remote control is
`remote-control-error`.

## 7. Security

- **Principal.** A client acts as `remote-control`, a guarded principal
  (`spec/security/principals.md`). While a request is served, every native command, at
  every depth, is checked for that principal, and every program is started on its behalf.
  `open`'s visit is the owner's, bounded by R45–R49. `eval` runs under the runtime's guard
  as that principal (`spec/security/broker.md`).
- **Grants checked.**
  - `remote-control-grants`: `processes` is the blanket `process` grant, `network` and
    `files` are the guard's blankets, and `external` lifts R28.6 and R42's class hold;
  - a pre-existing `command` grant for `remote-control` on a command's name;
  - the owner's yes for one request;
  - for files, the file commands are allowed only through R29's approved path
    (`principal_may_use_file`).
- **Who can connect.** For remote control, only processes of edom's uid (R8) that can
  read the token (mode 0600 in a 0700 directory). For the edit server, likewise: processes
  of edom's uid with its token, which edom's terminals are given and the file beside the
  socket holds (R64, R66); what they open is held as `open`'s is (R77).
- **Untrusted input and its bounds.**
  - **Remote control.** Lines are at most 1 MiB. There are at most 8 connections, at most
    64 pending requests per connection and at most 256 queued events. A connection is
    dropped after 600 s idle, after a 30 s write stall, or with 128 queued answers.
    Questions time out after 60 s, and so do running commands. An evaluation's memory is
    at most 256 MiB, and its value and output are at most 262,144 characters each. The log
    keeps at most 2000 lines.
  - **Edit server.** Lines are at most 64 KiB. There are at most 8 connections, and a
    connection is dropped after 10 s of silence. Client threads have 128 KiB stacks.
- **What reads-off still discloses.** Outcomes (a side channel, for example
  `search-forward`), whether a command exists, that a prompt or question is open, whether
  a path can be visited, and the kill ring and undo effects listed in SEC-0104.
- **Known limits, not rules.** A client's `undo` may undo the owner's newest change (the
  one undo log does not record principals; SEC-0104). A Lisp command a client ran that goes
  on in the background acts, after the serving window, as its definer, and its kills may
  reach the pasteboard.

### The remote-control client as an attacker

What a process holding `ctl.token` can do, and where each limit is held:

| It can | It cannot | Choke point | Test |
|---|---|---|---|
| connect, if of edom's uid | connect from another uid | peer check, R8 | `core/src/remote_control.rs::tests::only_the_same_user_is_served` (verdict only) |
| run `pure`, Lisp non-`external` and edits-only commands | run anything else without the owner's yes or `external` | R28, and `spec/security/principals.md` at every depth | `rc::an_external_command_waits_for_the_owner`, `core/tests/principals.rs::other_commands_are_refused_and_the_owners_run` |
| type keys | type into an owner-only question or a foreign prompt | R28.4–5, R33.1, R92 | `rc::a_client_does_not_type_into_the_owners_prompt` |
| show a file or directory (`open`) | start project code by doing so | R98–R100, the process choke point (`set_code_held`) | `rc::an_opened_file_starts_nothing_until_the_owner_acts` |
| read, eval, subscribe, only with reads on | read anything with reads off | R21–R24, R89 | `rc::actions_only_by_default_nothing_is_read_back` |
| eval control Lisp as `remote-control` (as the owner once it outlasts its budget: D33) | reach files, network, programs without grants (guard-only for files and network, R103) | the Racket guard; the process choke point; R122 (not met) | `rc::eval_runs_as_the_principal_under_its_grants_and_is_undone`, `lisp/init/tests/remote-control-test.rkt` |
| — | change its own settings, run evaluating commands, get `always` | R25, R28.2, R30 | `rc::the_client_cannot_turn_reads_on`, `rc::queries_and_local_commands_work_and_are_undone_and_logged` |
| — | write the pasteboard | R29 (`KillHow::Remote`) | `rc::what_a_client_kills_stays_off_the_pasteboard` |
| fill memory up to 512 requests of 1 MiB | more (D11 today) | R79 | untested beyond the 65th request |
| — | forge log lines | R105 | `core/src/remote_control.rs::tests::the_clients_text_is_one_line_and_cut` |

### The edit server and another local process

Any process of edom's uid can read `edit.token` (0600 in a 0700 directory) and so is a
full edit client. It can: open any absolute path as held (R77, R98), make edom load any
`http(s)` URL in the default profile (R108), ask for a frame, raise the window, and make
the owner see a buffer he did not ask for. It cannot: write a file (only the owner's
`server-edit` saves), run project code through the visit (R98–R100), or reach edom from
another uid (R65). Choke points: the peer check and the token (R65, R66), `visit_held` and
the process choke point. Tests: `core/tests/edit_server.rs::a_request_without_the_token_is_refused`,
`::what_the_edit_server_opens_is_held_until_the_owner_acts`; the peer check end to end and
R108 are untested.

### Past findings and the rules that rule them out

| Finding | General property | Rules |
|---|---|---|
| Audit 2026-11-20 C1: values formatted outside the guard | a client's value is printed on its principal's thread | R41 (Value) |
| Audit 2026-11-20: always-allowed deny-list of eval commands | evaluating commands refused by property | R28.2, R102.1 (SEC-0088) |
| Audit 2026-11-20: `always` persisted for remote control | no grant outlives a request | R30, R102.6 (SEC-0086) |
| F-18, SEC-0097: the edit server trusted every process; unbounded `read_line` | peer check, size and connection caps on every socket | R8–R11, R65, R79–R81 |
| The edit server without a token (D4, SEC-0111) | every socket of edom needs a per-start token | R64, R66, R83, R110 |
| Round 3 H2: `open` started language servers | a visit for anyone but the owner starts no project code | R48, R49, R77, R98–R100 |
| `open`'s partial hold | the hold covers every path of a visit, files and directories, failures included | R45.3, R98.1, D6 |
| Round 3 H3: kills to the pasteboard | what runs for a client never writes the pasteboard | R29, R102.5 |
| Round 3 M3: remote keys into the owner's prompt | a client never touches a prompt it did not open, before or after a yes | R28.4–5, R33.1, R92 |
| Round 3 M4: `open`'s errors as an oracle | one fixed message per failure; the log keeps why | R47, R89 |
| Round 3 M5: no server-side method scope | the owner scopes methods server side | R20 |
| Round 3 low: `open`'s column overflow | positions saturate and clamp | R45.5 |
| Round 3 low: `open` pollutes the recent files | a held buffer is not recent until the owner acts | R48, R100 |
| Round 3 M6: a FIFO swapped in before the read | reads never block on a non-regular file | R101 |
| Round 3 low: agent undo reverts the owner's edit | known limit (above) | none |

## 8. Performance

- On the editor thread, `remote_control_next` runs between frames. Without subscribers,
  its cost is proportional to the number of waiting requests. With subscribers, each look
  takes a snapshot that is proportional to the number of buffers (their revisions), the
  main buffer's mode line and the prompt.
- Each log line rewrites the whole log buffer, at most 2000 lines.
- The editor never blocks on a client (R54). Reading, authenticating and writing happen
  on the listener's threads (256 KiB stacks for remote control).
- No bench measures remote control or the edit server. There is no time bound beyond the
  caps in section 7.
- **R111.** One call of `Session::serve_remote_control` (`lisp-host/src/session.rs`) MUST
  hand on at most 64 pieces of work (commands and keys) and then return, so that the
  owner's input and a frame come between; the rest wait for the next call. A `keys`
  request of many keys is fed across calls. (D23)
- **R112.** The log MUST cost O(one line) per answer on the editor thread, not a rewrite
  of its 2,000 lines. (D24)

## 9. Conformance

Tests are cited as `path::name`. The tests in `tests/integration/tests/remote_control.rs`
are written as `rc::name`, and `lisp/init/tests/remote-control-test.rkt` cases by their
title.

| Rule | Test |
|---|---|
| R1 | `rc::off_by_default_nothing_listens` |
| R2 | unchecked (shell `main.rs`) |
| R3 | `rc::the_directory_and_token_are_private_and_the_token_changes_on_restart` (mode 0700, a 0755 directory refused); a link or another owner unchecked |
| R4 | `core/tests/edit_server.rs::a_socket_in_use_is_refused` (the shared `listen_socket`); the 0600 mode of the socket unchecked |
| R5 | `core/src/remote_control.rs::tests::tokens_compare_whole_and_differ`, `rc::the_directory_and_token_are_private_and_the_token_changes_on_restart` |
| R6 | `rc::off_by_default_nothing_listens` (files removed); answering `stopped` unchecked |
| R7 | unchecked |
| R8 | `core/src/remote_control.rs::tests::only_the_same_user_is_served` (the verdict only); end to end unchecked |
| R9, R10 | unchecked |
| R11 | blank lines and `too-large` unchecked |
| R12, R13 | `core/src/remote_control.rs::tests::requests_need_the_token_and_name_a_method`, `rc::a_bad_or_missing_token_is_refused_and_logged`, `rc::version_two_reads_ahead_answers_in_order_and_keeps_version_one` (unsupported-api, unknown-method) |
| R14 | `rc::a_bad_or_missing_token_is_refused_and_logged` (logged) |
| R15 | `rc::a_bad_or_missing_token_is_refused_and_logged` |
| R16 | all `rc::` tests |
| R17 | `rc::version_two_reads_ahead_answers_in_order_and_keeps_version_one` |
| R18 | `rc::a_request_beyond_the_64_waiting_is_answered_busy_at_once` |
| R19 | `rc::a_waiting_request_is_cancelled_and_its_question_taken_away` |
| R20 | `rc::the_owner_scopes_the_methods` |
| R21 | `rc::actions_only_by_default_nothing_is_read_back` |
| R22 | `rc::actions_only_by_default_nothing_is_read_back`, `rc::queries_and_local_commands_work_and_are_undone_and_logged` |
| R23 | `core/src/remote_control.rs::tests::a_failure_while_reads_are_off_says_only_its_kind`, `rc::actions_only_by_default_nothing_is_read_back` |
| R24 | `rc::actions_only_by_default_nothing_is_read_back` (subscriptions end); an `eval` ending after the switch unchecked |
| R25 | `rc::the_client_cannot_turn_reads_on`, `rc::eval_runs_as_the_principal_under_its_grants_and_is_undone` (setopt in eval), `core/tests/principals.rs::a_guarded_package_sets_only_its_own_settings` |
| R26 | `rc::version_two_reads_ahead_answers_in_order_and_keeps_version_one`, `rc::actions_only_by_default_nothing_is_read_back` (`reads`), `rc::the_owner_scopes_the_methods` (`allowed`) |
| R27 | `core/src/remote_control.rs::tests::requests_need_the_token_and_name_a_method` (args); prefix and fraction errors unchecked |
| R28 | `rc::queries_and_local_commands_work_and_are_undone_and_logged` (unknown, evaluating, `eval-expression`), `rc::an_external_command_waits_for_the_owner` (external, granted), `rc::a_client_does_not_type_into_the_owners_prompt`; the legacy `command` grant unchecked |
| R29 | `core/tests/principals.rs` (every family from remote control: `writing_files_needs_the_owners_grant`, `programs_need_a_process_grant_whichever_feature_starts_them`, `other_commands_are_refused_and_the_owners_run`), `rc::what_a_client_kills_stays_off_the_pasteboard` |
| R30 | `rc::a_question_after_the_last_window_closed_is_refused_at_once`, `rc::an_external_command_waits_for_the_owner` (no-window, `no`/`yes` only, declined, yes, timeout, client cannot answer); declined by `C-g` unchecked; the question delay: `core/tests/editor.rs::keys_typed_as_a_security_question_appears_do_not_answer_it` |
| R31 | unchecked |
| R32 | `core/src/remote_control.rs::tests::requests_need_the_token_and_name_a_method` (`C-` refused) |
| R33 | `rc::an_external_command_waits_for_the_owner` (keys that run an external command), `rc::a_client_does_not_type_into_the_owners_prompt`, `rc::keys_accept_a_prompt_they_opened_and_ask_about_what_it_runs` (accepting a prompt the keys did not open is `busy`); terminal and page questions unchecked |
| R34 | `rc::keys_accept_a_prompt_they_opened_and_ask_about_what_it_runs`; the `key N:` prefix unchecked |
| R35 | `rc::keys_accept_a_prompt_they_opened_and_ask_about_what_it_runs`, `rc::queries_and_local_commands_work_and_are_undone_and_logged` (undo per key) |
| R36, R37 | `rc::actions_only_by_default_nothing_is_read_back` (reads-off), `rc::eval_runs_as_the_principal_under_its_grants_and_is_undone` (busy while a grant question is open); `no-lisp` unchecked |
| R38–R40 | `rc::eval_runs_as_the_principal_under_its_grants_and_is_undone` (end to end); nonce mismatch and R39 unchecked |
| R41 | `lisp/init/tests/remote-control-test.rkt`: "values are printed as the REPL prints them, with what the code printed", "an error says its line", "it runs as the principal, not as the owner", "it may not leave code behind", "nothing but the control Lisp, whose code may not reach Racket's", "a value a package made prints as remote control, not as the owner (SEC-0081)"; memory limit and clipping unchecked |
| R42 | `rc::eval_runs_as_the_principal_under_its_grants_and_is_undone` (program asked once and refused, external command refused, granted processes), `core/tests/principals.rs::programs_need_a_process_grant_whichever_feature_starts_them` |
| R43 | `rc::eval_runs_as_the_principal_under_its_grants_and_is_undone` (size, not code) |
| R44 | `core/src/remote_control.rs::tests::open_takes_an_absolute_path_or_one_relative_to_cwd`, the distribution's open_shows_a_file_at_its_line_without_asking |
| R45 | the distribution's open_shows_a_file_at_its_line_without_asking (line and column, clamp to line end, FIFO, missing, directory, busy, raise), `rc::open_says_one_thing_whatever_failed` (`u64::MAX` column) |
| R46 | the distribution's open_shows_a_file_at_its_line_without_asking (nothing asked) |
| R47 | `rc::open_says_one_thing_whatever_failed` |
| R48, R49 | `rc::an_opened_file_starts_nothing_until_the_owner_acts` |
| R50 | `rc::queries_and_local_commands_work_and_are_undone_and_logged`, `core/tests/principals.rs::a_secret_being_typed_is_read_by_nobody`; `describe-command` and `describe-setting` with reads on unchecked |
| R51, R52 | `core/src/remote_control.rs::tests::subscriptions_and_cancels_parse`, `rc::subscribers_hear_edits_commands_messages_and_prompts` |
| R53 | `rc::subscribers_hear_edits_commands_messages_and_prompts`, `rc::buffer_changes_chain_from_rev_to_rev_and_events_are_numbered` |
| R54, R55 | unchecked |
| R56, R57 | `core/src/remote_control.rs::tests::a_slow_client_loses_events_not_answers_and_is_told`, `rc::buffer_changes_chain_from_rev_to_rev_and_events_are_numbered` |
| R58–R60 | `core/src/remote_control.rs::tests::subscriptions_and_cancels_parse`, `rc::a_waiting_request_is_cancelled_and_its_question_taken_away`; cancelling a running Lisp command and its jobs unchecked |
| R61, R62 | unchecked |
| R63 | `rc::queries_and_local_commands_work_and_are_undone_and_logged`, `rc::actions_only_by_default_nothing_is_read_back` (format `query   buffers  => reads-off`), the distribution's open_shows_a_file_at_its_line_without_asking (path); the 2000-line cap unchecked |
| R64 | `core/tests/edit_server.rs::a_socket_in_use_is_refused`, `::a_request_without_the_token_is_refused` (the token file); the shell's directory choice unchecked |
| R65 | `core/tests/edit_server.rs::a_long_request_and_one_client_too_many_are_refused`; the peer check end to end and the 10 s idle limit unchecked |
| R66–R69 | `core/tests/edit_server.rs::a_request_without_the_token_is_refused`, `core/tests/edit_server.rs::a_client_waits_until_its_buffer_is_finished_in_the_terminals_window`, `shell/tests/edit.rs::the_client_blocks_until_the_buffer_is_finished`; parse errors and the removal on failure unchecked |
| R70, R72 | `core/tests/edit_server.rs::z_q_cancels_z_z_finishes_and_killing_the_buffer_finishes`; "edom quit" unchecked |
| R71 | `core/tests/edit_server.rs::prose_for_a_client_is_markdown_with_the_owners_input_method_and_auto_fill` |
| R73 | `core/tests/edit_server.rs::another_launch_forwards_its_files_and_asks_to_come_forward`, `core/tests/edit_server.rs::another_launch_can_ask_for_a_frame`, `core/tests/edit_server.rs::a_request_before_the_waker_wakes_the_editor_when_it_is_set` |
| R74 | `core/tests/edit_server.rs::terminals_are_given_the_client_as_editor`, `core/tests/edit_server.rs::the_zsh_shim_keeps_editor_past_the_users_startup_files` |
| R75 | `shell/tests/edit.rs::the_client_blocks_until_the_buffer_is_finished`, `shell/tests/edit.rs::the_client_fails_without_edom`, `shell/tests/edit.rs::the_client_sends_the_token_from_beside_the_socket_or_its_terminal`, `shell/src/bin/edom-edit.rs::tests::only_an_ok_member_of_its_own_is_success` (exit status) |
| R76 | `shell/tests/ctl.rs::edom_ctl_round_trips`, `shell/src/bin/edom-ctl.rs::tests::open_takes_a_file_a_line_and_a_column`, `shell/src/bin/edom-ctl.rs::tests::arguments_and_params`, `shell/src/bin/edom-ctl.rs::tests::answers_parse_and_print_back`; the directory checks unchecked |
| R77 | `core/tests/edit_server.rs::what_the_edit_server_opens_is_held_until_the_owner_acts` |
| R78 | `shell/src/bin/edom-edit.rs::tests::only_an_ok_member_of_its_own_is_success` |
| R79 | `rc::a_request_beyond_the_64_waiting_is_answered_busy_at_once`, `rc::busy_answers_never_let_a_further_request_in` |
| R80 | `core/src/remote_control.rs::tests::a_slow_client_loses_events_not_answers_and_is_told` (events); the 129th answer unchecked |
| R81, R82 | unchecked |
| R83 | `core/src/remote_control.rs::tests::tokens_compare_whole_and_differ`, `rc::the_directory_and_token_are_private_and_the_token_changes_on_restart`; a non-string token and a changed file unchecked |
| R84, R85 | unchecked (mode 0600 of the socket: R4) |
| R86 | `rc::a_bad_or_missing_token_is_refused_and_logged` (in part) |
| R87 | unchecked |
| R88 | `rc::a_waiting_request_is_cancelled_and_its_question_taken_away` (in part); a late report after `timeout` unchecked |
| R89 | `rc::actions_only_by_default_nothing_is_read_back`, `rc::open_says_one_thing_whatever_failed`, `core/src/remote_control.rs::tests::a_failure_while_reads_are_off_says_only_its_kind` |
| R90, R91, R93 | unchecked |
| R92 | `rc::a_yes_does_not_skip_the_prompt_checks` (a `run`; a `keys` request's approved key unchecked) |
| R94 | `core/src/tree.rs::tests::removal_takes_the_subtree_and_never_reuses_ids` (ids); the rest unchecked |
| R95 | `rc::the_owner_scopes_the_methods`, `rc::actions_only_by_default_nothing_is_read_back` (in part) |
| R96, R97 | unchecked |
| R98 | `rc::an_opened_file_starts_nothing_until_the_owner_acts`, `core/tests/edit_server.rs::what_the_edit_server_opens_is_held_until_the_owner_acts` (transitions 1, 2), `core/tests/edit_server.rs::a_url_in_a_forwarded_launch_does_not_end_the_hold` (transition 3, a forwarded URL); the rest of 3 unchecked |
| R99 | edom-vc's a_held_buffer_asks_for_no_head (the mode line's head); the language client's and direnv's checks unchecked here |
| R100 | `core/tests/session.rs::a_held_buffer_is_left_out_of_the_session` |
| R101 | `core/src/fs.rs::tests::a_fifo_is_refused_without_blocking` (the read); through `open` unchecked |
| R102 | the tests of R25, R28, R29, R30, R33, R41 and R48 together |
| R103 | `lisp/init/tests/remote-control-test.rkt` ("it runs as the principal, not as the owner", "nothing but the control Lisp, whose code may not reach Racket's"); that the core checks hold without the guard unchecked |
| R104 | unchecked |
| R105, R106 | `core/src/remote_control.rs::tests::the_clients_text_is_one_line_and_cut` (the cleaning and the log; the question's text is built with it, unchecked) |
| R107 | `core/tests/edit_server.rs::a_request_of_more_than_64_items_is_refused` |
| R108 | unchecked |
| R109 | `shell/tests/edit.rs::the_client_sends_the_token_from_beside_the_socket_or_its_terminal` (in part; the mode and owner checks of `edom-ctl` and `edom-edit` unchecked) |
| R110 | `rc::the_directory_and_token_are_private_and_the_token_changes_on_restart` (in part) |
| R111, R112 | unchecked |
| R113–R116, R118 | unchecked (second pass, 2026-11-21) |
| R117 | `core/tests/principals.rs::a_key_typed_ahead_of_an_open_does_not_take_the_hold` (`open`; an edit request and a forwarded launch unchecked) |
| R122, R123 | `tests/integration/tests/boundary.rs::a_remote_eval_past_its_budget_is_still_remote_controls`, `::a_remote_control_clients_keys_are_not_the_owners` (through the socket) |
| R121 (a remote name) | `core/tests/remote_files.rs::remote_controls_open_of_a_remote_file_is_held` (through the socket) |
| R124 | `tests/integration/tests/boundary.rs::remote_controls_socket_reads_what_its_eval_may` |
| R125 | `tests/integration/tests/remote_control.rs::subscribers_hear_nothing_of_a_secret_being_typed` |
| R126 | `tests/integration/tests/boundary.rs::remote_eval_runs_in_a_sandboxed_runtime_of_its_own`, `lisp-host/src/connection_matrix_tests.rs::every_cell_is_decided_by_the_connection_whatever_the_path` (the eval connection's cells) |
| R127 | `core/src/remote_control.rs::tests::remote_controls_command_grant_is_a_handle_on_its_definition` (seen failing first: another file's command ran under the grant), `tests/integration/tests/remote_control.rs::a_command_grant_is_a_handle_on_its_definition_through_the_socket` |

**Unchecked rules, in summary:**
- R2, R7, R9, R10, R31, R54, R55, R61 and R62;
- these parts of other rules:
  - the 0600 mode of the socket (R4);
  - answering `stopped` (R6);
  - the peer check end to end (R8, R65);
  - `too-large` (R11);
  - `no-lisp` and the nonce check (R37–R40);
  - clipping and the memory limit (R41);
  - questions for terminals and pages (R33);
  - cancelling running work and jobs (R59);
  - the log's cap (R63);
  - the edit server's idle limit and parse errors (R65–R68);
  - `edom-ctl`'s directory checks (R76).
- of the hardening rules, untested: R81, R82, R84, R85, R87, R90–R93, R96, R97, R99, R100,
  R104–R108, R111, R112 (21), and parts of R79, R80, R83, R86, R88, R94, R98, R101, R103,
  R109, R110.
- R115: `core/tests/use_package.rs::a_stub_another_principal_ran_runs_its_command_for_that_principal`;
- R116: `core/tests/principals.rs::keys_pending_for_one_principal_do_not_complete_with_anothers`;
- of the second pass's rules, untested: R113, R114, R118 (3).
- of the third pass's rules (2026-11-22), untested: R119, R120, R121 (3).

### Tests to tag

These tests check rules of this file and carry no `// spec: platform/remote-control#Rn`
comment yet (the form used in `core/tests/edit_server.rs:141`):

- `tests/integration/tests/remote_control.rs`: `off_by_default_nothing_listens` (R1, R6);
  `the_directory_and_token_are_private_and_the_token_changes_on_restart` (R3, R5, R83,
  R110); `a_bad_or_missing_token_is_refused_and_logged` (R12–R15, R86);
  `queries_and_local_commands_work_and_are_undone_and_logged` (R22, R28, R35, R50, R63);
  `an_external_command_waits_for_the_owner` (R28, R30, R33);
  `eval_runs_as_the_principal_under_its_grants_and_is_undone` (R25, R36–R43);
  `version_two_reads_ahead_answers_in_order_and_keeps_version_one` (R13, R17, R26);
  `a_waiting_request_is_cancelled_and_its_question_taken_away` (R19, R58–R60, R88);
  `subscribers_hear_edits_commands_messages_and_prompts` (R51–R53);
  `buffer_changes_chain_from_rev_to_rev_and_events_are_numbered` (R53, R56, R57);
  `actions_only_by_default_nothing_is_read_back` (R21–R24, R26, R89);
  `the_client_cannot_turn_reads_on` (R25); the distribution's open_shows_a_file_at_its_line_without_asking
  (R44–R46, R63); `an_opened_file_starts_nothing_until_the_owner_acts` (R48, R49, R98);
  `what_a_client_kills_stays_off_the_pasteboard` (R29);
  `a_client_does_not_type_into_the_owners_prompt` (R28, R33); `the_owner_scopes_the_methods`
  (R20, R26, R95); `open_says_one_thing_whatever_failed` (R45, R47, R89).
- `core/tests/edit_server.rs`: `a_client_waits_until_its_buffer_is_finished_in_the_terminals_window`
  (R66–R69); `z_q_cancels_z_z_finishes_and_killing_the_buffer_finishes` (R70, R72);
  `a_long_request_and_one_client_too_many_are_refused` (R65); `a_socket_in_use_is_refused`
  (R4, R64); `the_zsh_shim_keeps_editor_past_the_users_startup_files` (R74);
  `another_launch_forwards_its_files_and_asks_to_come_forward`,
  `another_launch_can_ask_for_a_frame`,
  `a_request_before_the_waker_wakes_the_editor_when_it_is_set` (R73);
  `prose_for_a_client_is_markdown_with_the_owners_input_method_and_auto_fill` (R71).
- `shell/tests/edit.rs`: `the_client_blocks_until_the_buffer_is_finished` (R66–R69, R75);
  `the_client_fails_without_edom` (R75).
- `shell/tests/ctl.rs::edom_ctl_round_trips` (R76).
- `core/src/remote_control.rs::tests`: `tokens_compare_whole_and_differ` (R5, R83);
  `requests_need_the_token_and_name_a_method` (R12, R13, R27, R32);
  `open_takes_an_absolute_path_or_one_relative_to_cwd` (R44);
  `a_failure_while_reads_are_off_says_only_its_kind` (R23, R89);
  `only_the_same_user_is_served` (R8); `subscriptions_and_cancels_parse` (R51, R52,
  R58–R60); `a_slow_client_loses_events_not_answers_and_is_told` (R56, R57, R80).
- `shell/src/bin/edom-ctl.rs::tests`: `answers_parse_and_print_back`,
  `arguments_and_params`, `open_takes_a_file_a_line_and_a_column` (R76).
- `lisp/init/tests/remote-control-test.rkt`: every case listed under R41 (R41, R103), with
  the Racket comment form `; spec: platform/remote-control#R41`.

## 10. Divergences

- **D6. Code held for a file that was already open (R45).** Code is held before the visit
  even when the file was already open, or when the visit then fails. Project code waits
  for the owner's next command in those cases too. The reference says such a file "is
  only shown". This errs on the safe side.
- **D8. `edom-ctl`'s directory check (R76).** The reference says `edom-ctl` checks that
  the directory is "the user's own". It checks that the directory and `ctl.token` have the
  same owner, not that this owner is the current user. It reads the token's metadata
  following links. The server's peer check (R8) is the boundary that holds.
- **D10. Logging of unauthenticated lines (R13, R14).** A line that is not JSON is
  answered `bad-request` before the token is looked at, and the connection stays open. It
  is logged twice: once as the listener's note and once when it is answered. A process of
  the owner's uid without the token can fill the log within its 2000-line cap.
- **D11.** Resolved (leftovers): the listener's own answers (`busy`, `too-large`,
  `unauthorized`, `stopped`) go through `Outbox::refuse`, which leaves the count alone
  (`rc::busy_answers_never_let_a_further_request_in`).
- **D12. A failed nonce leaves `eval` waiting (R90).** `let nonce = new_token().ok()?`
  (`core/src/remote_control.rs:1808`) returns with the request still `Ready`; it is taken up
  again at every look.
- **D13. The listeners (R91).** Refusals are written from the accept thread with no write
  timeout (`core/src/remote_control.rs:1399-1412`, `core/src/edit_server.rs:473-490`; a
  line of under 200 bytes, so a block needs a full socket buffer). An `accept` error is
  retried at once (`core/src/remote_control.rs:1403`, `core/src/edit_server.rs:469`), a
  busy loop while the process is out of descriptors.
- **D14.** Resolved (leftovers): an approved `run`, and an approved `keys` request's key,
  make R28.4–5 and R33.1 again at the take-up (`remote_control_moment`;
  `rc::a_yes_does_not_skip_the_prompt_checks`).
- **D15. Stopping leaves the question open (R96).** `RemoteControl::stop`
  (`core/src/remote_control.rs:1122-1147`) does not clear `asking` or abort its prompt.
  The question stays; a later `yes` finds no request and says `Remote control: allowed`.
- **D16.** Resolved (leftovers): `open_forwarded` opens the URLs with
  `RemoteControl::forwarding` set, so `remote_control_owner_acted` does nothing
  (`core/tests/edit_server.rs::a_url_in_a_forwarded_launch_does_not_end_the_hold`).
- **D17.** Resolved (leftovers): the version-control head segment asks nothing for a held
  buffer (`vc_head_of`; `packages/vc/tests/vc.rs::a_held_buffer_asks_for_no_head`), so
  `jj` and `git` run for a project only for a buffer of the owner's. The language client
  and direnv checked already.
- **D18.** Resolved (leftovers): a held buffer is left out of the session
  (`saved_content`; `core/tests/session.rs::a_held_buffer_is_left_out_of_the_session`).
- **D19.** Resolved (security round 2): `remote_control_log` cleans the method, summary
  and outcome with `one_line`, and the echo area's `Opened PATH` and the edit server's
  `Editing PATH` use it too.
- **D20.** Resolved (security round 2): the question shows the arguments and keys through
  `one_line_cut(_, 200)`.
- **D21.** Resolved (leftovers): at most 64 items per request (`EDIT_ITEM_LIMIT`, R107;
  `core/tests/edit_server.rs::a_request_of_more_than_64_items_is_refused`).
- **D22.** Resolved (security round 2): `edom-ctl` takes the token only from a plain file,
  not a link, with no bit of `0o077`; `edom-edit` also checks that its owner is the owner
  of the directory holding it.
- **D23. All remote work in one call (R111).** `serve_remote_control`
  (`lisp-host/src/session.rs:418`) loops until `remote_control_next` returns `None`: 8
  connections × 64 requests, or one `keys` request of tens of thousands of keys, run in one
  call on the editor thread with no input or frame between.
- **D24. The log rewrites itself (R112).** `remote_control_log`
  (`core/src/remote_control.rs:1450-1498`) copies and replaces the whole buffer for each
  line.
- **D25. The hold ends by itself after `open` (R98.3, R114).** Resolved (security round 3, SEC-0134), untested: a lazy call and keys read again run with `running_deferred` set, and `remote_control_owner_acted` does nothing then. As first found: Visiting a file sets its
  major mode, which queues `MODE-hook` (`core/src/major_mode.rs:569-571`), which runs
  `use_package_hook_fired` (`core/src/package/hooks.rs:697`). For a loaded package with a
  `#:hook` pair on that mode (the usual `(use-package lsp #:hook (prog-mode . lsp-mode))`)
  or one of edom's own packages, the call is queued ready with no serial
  (`core/src/package/use_package.rs:2436-2444`, `:2457-2460`, `:2483-2485`) and the session runs it at the next pump,
  outside serving (`lisp-host/src/session.rs:361`, `:396-399`), through
  `run_command_with_args` at depth 0. For a native command that is an outermost command
  not for Lisp, so `remote_control_owner_acted` runs (`core/src/editor.rs:1471-1474`): code
  held goes off, and the held buffer `open` just made current (R45.4) becomes the owner's,
  its `find-file-hook` and language server included, before the owner has touched a key.
  Found by reading; no test opens a file with a `#:hook` pair configured.
- **D26. Deferred work runs as the owner (R115).** Resolved (security round 3, SEC-0134): a lazy call runs for the principal that ran its stub (remote control's is then held to its R29 checks as that principal, not run as the owner), and a client's keys left waiting for a keymap are dropped. Tested: `core/tests/use_package.rs::a_stub_another_principal_ran_runs_its_command_for_that_principal`. As first found: `LazyCall`
  (`core/src/package/use_package.rs:308-317`) records no principal and no serving; a stub
  a client ran (with the owner's yes for the stub, or the `external` grant) queues its
  real command (`:981-987`), which runs later as the owner's (no serving, no R29 checks,
  programs not on `remote-control`'s behalf, kills to the pasteboard). `keymap_arrived`
  (`core/src/editor.rs:2650-2666`) replays the pending keys, a client's among them, through
  the session's key path (`lisp-host/src/session.rs:401-403`) as typed by the owner, with
  no R33 check of the command they reach. The same holds for keys a guarded principal
  replays.
- **D27. Pending keys are shared between a client and the owner (R116).** Resolved (security round 3, SEC-0134), in its own way: a key of another principal than the one whose keys are pending clears them (and a keymap wait) and is read alone, rather than answered `busy`. Tested: `core/tests/principals.rs::keys_pending_for_one_principal_do_not_complete_with_anothers`. As first found: A `keys`
  request that ends on a prefix leaves it pending: nothing in `core/src/remote_control.rs`
  clears `pending` when a request is answered (the only clearing is the owner's `C-g` and
  the keymap wait's own paths, `core/src/editor.rs:2613-2633`). The owner's next key then
  completes the client's prefix as his own command (a client sends `C-x`; the owner's `k`
  runs `kill-buffer`). While a keymap wait is on, R33.3's lookup (`:2081-2086`) finds no
  command, so each further key of the client is fed without a check and kept for the
  replay of D26.
- **D28** Resolved (permission step 3, SEC-0171): `open_held` records when it made a held
  buffer current, and `remote_control_owner_acted` takes the hold only for a command a
  front-end event of the owner's ran, read no sooner than the question delay after
  (principals R82; the key's proof records when it was read). Seen failing before:
  `core/tests/principals.rs::a_key_typed_ahead_of_an_open_does_not_take_the_hold`. As first
  found: `remote_control_owner_acted` un-held the current buffer after any owner command,
  however soon after `open` made it current; nothing recorded when.
- **D29. Token files are checked, then read through the path (R118).** `edom-ctl` checks
  `symlink_metadata` (`shell/src/bin/edom-ctl.rs:426-428`) and later reads with
  `read_to_string`, which follows a link (`:447`); `edom-edit` likewise
  (`shell/src/bin/edom-edit.rs:56-59`) and `read_edit_server_token`
  (`core/src/edit_server.rs:81-85`). Only a process of the same uid can swap the file, so
  the reach is small.
- **D30. A directory `open` makes is not held (R98.1).** `open_held` holds code and
  returns `open_directory` without adding the directory buffer to `held`
  (`core/src/remote_control.rs:1347-1350`); R77 says only "with code held". Once the
  owner's next command anywhere turns code held off, R99 does not cover the directory
  buffer (its version-control segment, for one). R98.1's "a buffer it creates" and R77
  disagree; the code follows R77.

Third pass (2026-11-22). Checked against the code: D25's fix is there
(`running_deferred`, `core/src/remote_control.rs:1381-1388`, set by
`lisp-host/src/session.rs:409-411` and `core/src/package/use_package.rs:2443-2447`), still
untested. D12 holds, now at `core/src/remote_control.rs:1874`. D13 holds for both
listeners (`:1456-1462`, `core/src/edit_server.rs:498-501`); the daemon's is broker D25.
D15 and D28 hold (`remote_control_owner_acted` records no time, `:1381-1406`).

- **D31 (R119, R120).** The question delay is timed from the prompt's opening only
  (grants-trust D17); R117's delay is not built (D28), so R120 has nothing to apply to
  yet. Found by reading.
- **D32 (R121).** Remote files are designed, not built
  ([remote-files](remote-files.md)); recorded so that the hold is built with them. Superseded
  (ninth pass): remote files are built and `open` of a remote name holds nothing (D34).

### Ninth pass (2026-11-24)

Found by reading the code against the eighth pass's lesson (a missing field that falls
back to the owner). Earlier divergences rechecked: D12 holds (`let nonce =
new_token().ok()?`, `core/src/remote_control.rs:1882`); D28 and D31 hold
(`remote_control_owner_acted`, `:1381-1406`, records no time).

- **D33 (R41, R122; high, with reads on). A client's `eval` that outlasts its budget runs
  as the owner.** The host gives `remote-control-eval`'s invoke the principal
  `remote-control` only through the serving mark: `invoke` takes
  `running_for_remote_control()` for every command but `REMOTE_EVAL`, which it leaves to
  `deferred_principal()` and `command_principal` (`lisp-host/src/host.rs:686-693`), both
  `None` for the init file's plumbing, and the owner's runtime's `floor` is `None`
  (`:433-438`); so the live invoke's principal is the owner. While the request is served
  the core still sees `remote-control` (`acting_principal` falls back to the serving mark,
  `core/src/principal.rs:383-388`). But a Lisp command that overruns the session's budget
  returns `Background` (`lisp-host/src/session.rs:1145-1152`), serving is unmarked
  (`:1133-1136`), and the host's later pumps run outside it (`Session::pump`,
  `:1036-1039`). From then on the client's code is answered as the owner: its buffer
  queries name the invoke and nothing else (`LispToCore::Query` has no package;
  `lisp-host/src/host.rs:2026-2030`), its `ops` batches likewise (`:1912-1915`), and its
  `read-from-minibuffer` sends a package only when no invoke is named
  (`lisp/runtime/client.rkt:457`), so `request_principal` falls to the live principal
  (`lisp-host/src/host.rs:2281-2283`, `:1790-1806`). Only requests that carry the package
  `call-as-package` sets (`run-command`, `process-start`) stay the client's. A client with
  reads on and `eval` allowed (the default methods) sends code that spins past the budget
  and then reads any page of the default profile (`web_refuse_reading` passes everything
  with no acting principal, `core/src/web/reading.rs:73-75`; browser-security R29),
  reads `last-kbd-macro` (kmacro R124), edits page nodes as the owner with the class
  `external` that `remote-control-eval` declares (tree R65 does not hold it to its
  buffer), and opens a prompt, a `secret` one included, that is the owner's in every
  respect (no principal shown, not limited by principals R36), and gets back what he types
  into it. The general case of a Lisp command a client ran that goes on in the background
  is principals D12 (the command is its definer's code); this is the client's own code.
  The cited tests run the evaluation within its budget
  (`rc::eval_runs_as_the_principal_under_its_grants_and_is_undone`) or in Racket alone
  (`lisp/init/tests/remote-control-test.rkt`), so none reaches the host after serving
  ends. Found by reading.
- **D34 (R121, R98, R100; medium). Remote control's `open` of a remote name holds
  nothing.** D32 is out of date: remote files are built. `remote_control_open` sends a
  remote name to `open_remote_file` (`core/src/remote_control.rs:2766-2783`), not to
  `open_held`; `open_remote_file` (`core/src/remote/visit.rs:311-320`) neither adds the
  buffer to `held` nor sets the code hold (`remote_control_hold_code`, which only
  `visit_held` and `open_held` call, `core/src/remote_control.rs:1344-1368`), and makes it
  a recent file at once (`remote_note_opened`, `core/src/remote/visit.rs:815-825`). So a
  remote file a client opens is the owner's from the start: it is a recent file, it is
  written into the session (`core/src/session.rs:1068` looks only at `held`), and the
  features that wait for a held buffer (version control's head, R99; the language
  client; direnv) do not wait. Programs on the host still need a trusted remote root
  (remote-files R87, R186), so no untrusted project code runs; what is lost is R121's
  hold. The edit server and a forwarded launch go through `visit_held`
  (`core/src/edit_server.rs:634`, `:693`) and are held. Found by reading.
- **D35 (R123; low). A client's keys make an owner's connection.** `key_once` marks every
  key it dispatches as the owner's (`set_owner_key_effect(true)`,
  `lisp-host/src/session.rs:872`), and `serve_remote_control` feeds a `keys` request's
  chords through it (`:1159-1161`). A remote visit or listing a client's keys start
  (allowed by the owner's yes, R28) is therefore an owner's connect: ssh is given
  `edom-askpass` and its password or host-key questions are put to the owner
  (`core/src/remote/visit.rs:375`, `core/src/remote/ops.rs:78`, remote-files R15), for a
  host the client named. The answer goes to ssh, not to the client. The same mark lets a
  prompt the client's keys open take the keys the owner types as it appears (minibuffer
  R76). Found by reading.
- **D36 (security rules whose tests do not cross the boundary; medium as a class).** The
  boundary a client uses is the socket and its JSON lines, then the session and, for
  `eval`, the host and the Racket runtime. These rules are checked only inside the core or
  inside Racket:
  - R8 and R65 (the peer check): `only_the_same_user_is_served` and the edit server's
    tests call `peer_verdict` on a made-up result; no test connects as another user or
    with a failing `getpeereid`.
  - R29 (every family of command run for a client): `core/tests/principals.rs` sets
    `set_remote_control_serving(true)` on an `Editor` and runs the command there, never
    through `RemoteWork::Command` and the session's `run_command_with_args`; only the kill
    ring's part goes through the socket.
  - R41's "runs as the principal" and R103: `lisp/init/tests/remote-control-test.rkt`
    checks the Racket side's guard and confinement; that the host and the core answer the
    code's requests for `remote-control` is never checked (D33 is what that misses).
  - R50 (a secret prompt read by nobody): `core/tests/principals.rs::a_secret_being_typed_is_read_by_nobody`
    asks inside the core, not through `query`.
  - R116 (pending keys): `keys_pending_for_one_principal_do_not_complete_with_anothers`
    toggles the serving mark in the core; a `keys` request is not sent.
  - R121: untested at any level (D34).

### Resolution, ninth pass (round 9, 2026-11-24)

- **D33** Resolved (SEC-0166): every request the client's code makes names `remote-control`
  (protocol 21), and `remote-control-eval`'s invoke proves no principal
  (`Live::by_function`), so its code is `remote-control` in the background too and a request
  naming nothing is `(unknown)`'s.
- **D34** Resolved: `open` of a remote name goes through `open_remote_held`: code held, the
  buffer held and not a recent file until the owner acts in it.
- **D35** Resolved: a key a `keys` request types is not marked the owner's
  (`Session::key_once`, `handle_key`).
- **D36** Resolved in part: R29 (`run`, `keys`), R41 and R121 have tests through the socket
  (above). Still to do through it: R8 and R65 (another user's peer), R50, R103, R116.

### Tenth pass (2026-11-24)

Round 9's resolutions checked against the code. D33 holds: `remote-control-eval`'s invoke
is `by_function` (`lisp-host/src/host.rs:735`), so a request of the client's code is
`remote-control` by the package it names and one naming nothing is `(unknown)`'s
(`principal_of`, `:536-554`); its test goes through the socket past the budget
(`tests/integration/tests/boundary.rs::a_remote_eval_past_its_budget_is_still_remote_controls`),
though it reads `last-kbd-macro`, not a page. D34 holds: `remote_control_open` sends a
remote name to `open_remote_held` (`core/src/remote_control.rs:2781`), which holds code
and a buffer it made (`core/src/remote/visit.rs:325-338`), and `remote_control_owner_acted`
makes it a recent file once the owner acts in it (`core/src/remote_control.rs:1408-1412`);
its test goes through the socket. D35 holds: both key paths mark a key the owner's only
when remote control is not served (`lisp-host/src/session.rs:872-875`,
`core/src/editor.rs:2834-2836`), tested through the socket with a native command. The
eval's request kinds were read for a missing package: none found on the host's side.

- **D37 (R124, R50; kmacro R124, principals R59, browser-security R29; medium, needs
  reads on). The socket's `query` reads what `eval` is refused.** Round 8 and 9 closed
  these reads for the code of `eval` (the core refuses them to an acting principal), but
  `remote_control_query` (`core/src/remote_control.rs:2926-3096`) answers the socket's own
  queries with no principal and no check: `setting` (`:3010-3015`, `package_setting`)
  and `settings` (`:2984-3008`, every core setting then every package's) give
  `last-kbd-macro` (a core setting, `core/src/kmacro.rs:2588-2597`, kept as text at
  `:2083-2085`), so a client reads the owner's last macro, prompts' input among it, which
  kmacro R124 says a remote-control client MUST NOT; they and `describe-setting`
  (`:3085-3090`) also give every setting the owner's init files or Lisp define and every
  native package's, which principals R59 refuses to every other principal (a token kept
  in a `defcustom`). `buffer` (`:2954-2983`) hides only a concealed buffer: it never calls
  `web_refuse_reading` (`core/src/web/reading.rs:68`), so a page's field-edit buffer (what
  the owner typed into a page's field) and any text a page's or reader's buffer holds are
  read with no `page` grant, the `private` profile's too, against R29 and its Q5 ("private
  pages are never readable by packages or remote eval"); `buffers` (`:2937-2953`) names
  every buffer, a private page's title among them. R50's table says these queries return
  everything, so the specs disagree with each other as well as the code; R124 settles it
  the stricter way. Reads are off by default (R21), so this needs the owner to have
  turned them on. Found by reading.
- **D38 (R125, R53; minibuffer R90; low, needs reads on and a subscription). Events give
  a secret's length and keystroke timing.** `remote_control_events` queues `buffer-changed`
  for every buffer whose revision moved, with its `length` in characters
  (`core/src/remote_control.rs:2592-2617`, revisions from `remote_control_revs`,
  `:2515-2520`), concealed or not. While a secret prompt is open the minibuffer's
  revision moves at each key and its length is the secret's, so a subscribed client learns
  how many characters were typed and when, which minibuffer R90 and principals D20 hide
  from every principal but the owner. The `prompt` event already hides the input
  (`:2537-2544`) and the `buffer` query hides `point`; only the events leak. Found by
  reading.

### Round 10 (2026-11-25)

- **D37** Resolved: the socket's `setting`, `describe-setting` and `settings` read through
  `principal_may_read_setting` for `remote-control` (the last macro and the settings
  principals R59 refuses: refused, or listed with no value), and `buffer` and `buffers`
  through `principal_may_read_buffer` (browser-security R29: a page's reading only under
  remote control's `page` grant, a private page's never; its name `null` in `buffers`).
  Tested by R124's test.
- **D38** Resolved: no `buffer-changed` is queued for a concealed buffer, and its revision
  is taken as told meanwhile. Tested by R125's test.

### Eleventh pass (2026-11-26)

- **D39 (R127; principals R85, R90; minor).** Remote control's command grants are names:
  checked at `core/src/remote_control.rs:2087-2089`, `:2370-2376` and `:2741`, and
  `principal_may_run_lisp` returns for `remote-control` before R85's definition check
  (`core/src/principal/mod.rs:729`), so an owner's command remote control was allowed
  stays allowed when another of his files defines the name. The request's serial is
  carried as R82 of principals says (`core/src/remote_control.rs:2715-2728`,
  `lisp-host/src/session.rs:1415-1452`): verified.
- **D39** Resolved in part (SEC-0173): `remote_control_command_granted` decides remote
  control's `command` grants at all three of their checks as a handle on the command as the
  file that defined it at the grant's first use (principals R85's `command_handle`); a
  command of that name another file defines later is not covered and the owner is asked
  again by the request that runs it. Not built: R90's "decided by `Editor::decide`" (the
  checks are still remote control's own), and the test is the core's, not through the
  socket.

### Fix round 11b (2026-11-27, SEC-0174)

- **D39** Resolved (SEC-0174): remote control's `command` grants are decided by
  `Editor::decide` (`RequestKind::RunByRemoteControlGrant`, for the request's
  `Principal::RemoteControl`) at both of remote control's own checks; the check inside
  `decide`'s `RunNative` is the same function. Tested through the socket by R127's second
  test (not seen failing: round 11 made the grant a handle; this moves the decision).
