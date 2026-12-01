# Remote control

**API version: 4** (version 1's to 3's requests are answered as before while reads are
on; see the changelog). Tools outside edom (Claude Code, scripts, an editor plugin) drive
the running edom through a local socket: they open files in it, run its commands and type
keys into it, and, if you let them read, query it, evaluate control Lisp in it and hear
its events. This file is the contract; decision 0070 and SEC-0104 are the reasoning and
the threat model. The implementation is `core/src/remote_control.rs` (server),
`packages/remote-control` (the settings), `lisp/init/remote-control.rkt` (eval) and
`shell/src/bin/edom-ctl.rs` (the client).

## Turning it on

Off by default: nothing listens. In the init file:

```racket
(use-package remote-control)                  ; the package is off until declared
(remote-control-mode 1)
(setopt remote-control-reads #t)              ; optional: let clients read, see below
(setopt remote-control-grants '(processes))   ; optional, see Authorisation
(setopt remote-control-methods '(open))       ; optional: only show files, see below
```

The app then listens in `$TMPDIR/edom-ctl/` (on macOS a per-user directory), which it makes
with mode 0700 and refuses to use if it is not a directory of this user's that nobody else
may enter:

| File        | What                                                              |
|-------------|-------------------------------------------------------------------|
| `ctl.sock`  | the Unix socket (stream)                                          |
| `ctl.token` | 64 hex digits and a newline, mode 0600: a new one at every start  |

Only your one running edom (decision 0036) listens; scripted, test and bench runs never do.
Turning the setting off, or disabling the package, closes the socket and removes both files.

## Actions only, by default

With `remote-control-reads` off (the default) a client acts and hears back only whether it
did: nothing of what is in edom goes to it (SEC-0104). This is what an agent that should
show you its work, and not read yours, needs.

| Request | Reads off (default) | Reads on |
|---|---|---|
| `version` | answered, with `"reads": false` | answered, `"reads": true` |
| `query` (every name, `buffers` too: names are content) | refused `reads-off` | answered |
| `eval` | refused `reads-off` (its code could read any buffer) | evaluated |
| `subscribe` (any event) | refused `reads-off` (every event names a buffer, carries text or tells what you do) | subscribed |
| `unsubscribe`, `cancel` | answered | answered |
| `run`, `keys` | done; answered `{}`; a failure by its kind and a fixed message | done; answered with `buffer`, `point`, `message`, `prompt`; a failure with the command's message |
| `open` | done; answered `{}` or one fixed `file-error` | the same |

Turning reads off ends the subscriptions made while they were on, and an `eval` still
running is answered `reads-off`. A command's error kind is sent when it looks like a kind
(lowercase letters, digits and `-`), else `error`; its message, which may quote the
buffer, stays in `*remote-control*`. The core's own refusals (`not-allowed`, `busy`,
`declined`, `unknown-command`, ...) quote only what the client sent, and are sent as they
are. Only you set `remote-control-reads` (an init file, `M-x package-set`,
`list-settings`): a client's request, its code or a guarded package's code that tries is
refused, whichever command carries the value.

While a command runs for a client, what it kills or copies stays in edom's kill ring and
never reaches the macOS pasteboard (which any program of yours reads with `pbpaste`); a
kill of yours that makes a client's kill longer stays off it too. While a prompt is open
that the request did not open itself (yours: `M-x`, a `:` command line, a file name you
are typing), `run`, `keys` and `eval` are refused `busy`: a client types nothing where
one `RET` of yours would accept it.

## Which methods a client may use

`remote-control-methods` (all, by default) lists the methods the server answers besides
`version`, `cancel` and `unsubscribe`: `open`, `run`, `keys`, `query`, `eval`,
`subscribe`. Any other is refused `not-allowed`, whatever the client sends. `'(open)`
lets a client only show you files. `version` says which are allowed (`allowed`). Only you
set it, as `remote-control-reads`.

What reads off does not hide:

- **Outcomes.** Whether a command succeeds can depend on the text (`search-forward X`
  succeeds only if X is there), so a client that runs commands can learn about a buffer by
  probing. A client allowed only `open` (below) has nothing to probe with.
- **The kill ring.** What a client killed stays in edom's kill ring: a yank of yours
  pastes it, and a later yank by the client puts it in a buffer (which it may not read).
- **Undo.** A client's `undo` undoes the newest change of the buffer, which may be yours:
  edom does not tell your edits from a client's in the one undo log. You undo its undo.
- Whether a command exists (`unknown-command`), and that a prompt or a question is open
  (`busy`).

## Wire format

One JSON object per line each way (UTF-8, `\n`-terminated), as the editor server's. A
connection may carry any number of requests. They are read as they come, and taken up one
at a time, in order: answers come in the order of the requests. `cancel` is the exception:
it is handled when it arrives and answered at once. At most 64 requests of a connection
wait to be answered; one more is answered `busy` at once, ahead of the answers still to
come, so match answers by `id`. A request line is at most 1 MiB. A connection that sends
nothing for 600 s is ended as at end of input; one whose answers wait 30 s to be written,
or that lets 128 answers pile up unread, is closed. At most
8 clients are connected at once, and only processes of the user edom runs as: a peer of
another user is answered `unauthorized` and the connection closed.

Besides answers, a client that subscribed receives events (below): lines with `event` and
no `id`.

Request:

```json
{"id": 1, "api": 1, "token": "<ctl.token>", "method": "query", "params": {"name": "buffers"}}
```

- `id`: any JSON value, echoed in the answer.
- `api` (optional): the version the client speaks, 1 to 4; an edom that does not speak it
  answers `unsupported-api`, naming the versions it does.
- `token`: required on every request, compared in constant time. A missing or wrong token
  is answered `unauthorized` and the connection is closed.
- `params`: an object (default `{}`).

Answer:

```json
{"id": 1, "ok": true, "result": ...}
{"id": 1, "ok": false, "error": {"kind": "declined", "message": "you declined it in edom"}}
```

## Methods

### version

`{}` → `{"api": 4, "api-min": 1, "edom": "0.1.0", "methods": [...], "queries": [...],
"events": [...], "reads": false, "allowed": [...]}`. `reads` is `remote-control-reads`,
`allowed` what `remote-control-methods` allows.

### open

`{"path": PATH, "cwd": DIR, "line": N, "column": N}` shows a file: it is read as
`find-file` reads it, made current in the selected window of the focused frame, point put
at `line` and `column` (1-based, in characters; clamped to the buffer and the line), and
edom's window brought to the front. Result: `{}`. Never asks you; it is allowed as a
property of this method, and `find-file` itself still needs your yes. Logged with the path.

**Nothing starts for it until you act.** Opening a file in a trusted project would start
its language server, which runs the project's build scripts and proc macros, code the
client may have written, as you and outside any sandbox the client runs in. So a buffer
`open` made is held until you run a command in it: its `find-file-hook` waits, the
language client and direnv leave it alone, and it is not a recent file yet. Until your
next command anywhere, every program edom declares as running a project's code (a
language server, direnv, jj and git, Agda, helia, `terminal-run`, `:!`) is refused,
whatever starts it. A program not so declared is not held (a native package's own tool, a
guarded package's granted program, a build your init file's timer starts without saying
it runs the project's code). Once you act in the buffer
it is as if you had opened it: the server starts then. A file you had open already is only
shown. The edit server (`edom-edit`, another launch of edom) holds what it opens the same
way (SEC-0111).

- `path`: absolute, or relative to `cwd`, which must then be absolute (`edom-ctl` sends
  its working directory). `..` is resolved by name. Without `cwd`, a relative path is
  `bad-request`.
- `line` (optional) and `column` (optional, only with `line`): whole numbers from 1.
- A directory opens as `find-file` opens one (dired).
- A file that is not there is refused (`file-error`) and no buffer is made: a client
  shows what it made, and a wrong path should fail where it sees it. Anything that is not a
  regular file or a directory (a FIFO, a device) is refused before it is read.
- While a prompt is open in edom, or a question only you may answer, it is refused `busy`.
- Every other failure is one `file-error` with the same words, naming only the path the
  client gave; why (not there, not a file, too large, not UTF-8) is in `*remote-control*`.

What goes back to the client is whether it was done; the file's text is shown to you.

### query

`{"name": NAME, ...}`; never asks you. Only while reads are on (else `reads-off`).

| Name               | Parameters          | Result                                                        |
|--------------------|---------------------|---------------------------------------------------------------|
| `buffers`          |                     | `[{"id", "name", "file", "modified", "current"}]`             |
| `buffer`           | `buffer` (name; default the current) | `{"id", "name", "file", "modified", "text", "point", "point-max"}` |
| `settings`         |                     | `[{"name", "type", "value", "doc"}]`, the core's and packages' |
| `setting`          | `setting`           | `{"name", "value"}`                                           |
| `commands`         |                     | `[{"name", "effect", "doc", "package"}]`                      |
| `packages`         |                     | `[{"name", "kind", "version", "summary", "enabled", "error"}]`|
| `describe-key`     | `key` (`"C-x b"`)   | `{"key", "command", "layer", "effect", "doc", "source", "package", "text"}` or `null` |
| `describe-command` | `command`           | `{"name", "effect", "doc", "source", "package", "keys"}`      |
| `describe-setting` | `setting`           | `{"name", "text"}`, what `describe-variable` shows            |

Positions are 0-based character offsets, as in `docs/reference/protocol.md`.

### run

`{"command": NAME, "args": [...], "prefix": N}` runs a command as `M-x` does, in the current
buffer. Arguments are integers, strings, booleans, `null` (nil) and lists of them. Result,
while reads are on: `{"buffer", "point", "message", "prompt"}`, where the editor is
afterwards (`prompt`: whether the command left a prompt open); while they are off, `{}`.

### eval

Only while reads are on (else `reads-off`). `{"code": TEXT}` evaluates control Lisp
(`docs/reference/lisp-api.md`) as the principal `remote-control`. Result: `{"value": "...", "output": "..."}`, the last form's values as the
REPL prints them, each cut to 262,144 characters. Definitions stay for later requests (one namespace, not your init's). An
error is `eval-error` with `remote:LINE: message`. It needs the Lisp runtime (`no-lisp`
otherwise).

### keys

`{"keys": "C-x b"}` types the keys as you would (key syntax of `docs/reference/protocol.md`
section 10), one at a time, each checked as below. Result as for `run`. A prompt the keys
opened they may accept: `"M-x u p c a s e - w o r d RET"` runs `upcase-word`. What the
prompt then runs is checked as `run` checks it: an external command waits for your
yes, asked once the prompt is gone, and the keys after it are typed once he said yes.
Accepting a prompt these keys did not open is `busy`, as is typing into one.

### subscribe, unsubscribe

Only while reads are on: `subscribe` is refused `reads-off` otherwise, and turning reads off
ends every subscription. `{"events": ["buffer-changed", ...]}` (default: all) →
`{"events": [what the connection is subscribed to now]}`. `unsubscribe` takes the same (default: all). Events come as
`{"event": NAME, "seq": N, "data": {...}}`, as they happen, between frames:

| Event            | Data                                                                 |
|------------------|----------------------------------------------------------------------|
| `buffer-changed` | `{"buffer", "id", "rev", "since", "length"}`: the buffer went from rev `since` to rev `rev` |
| `command`        | `{"command"}`, every outermost command that ran                       |
| `message`        | `{"message"}`, every message said (`null` when the echo area cleared) |
| `mode-line`      | `{"buffer", "mode", "modified", "read-only", "line", "column"}` of the current buffer (`line` from 1, `column` from 0, in characters) |
| `prompt`         | `{"open", "prompt", "input"}` (a secret prompt's input is `null`)     |
| `dropped`        | `{"count", "last"}`: events dropped because the client read too slowly, the last one's `seq` |

What a client can rely on (decision 0103):

- **Every event is numbered.** `seq` counts the events of the connection from 1, the
  dropped ones too, so consecutive events differ by one and a gap is exactly what was
  dropped (`dropped` says how many and the last number; it has no `seq` of its own).
- **Commands and messages are each an event**: every outermost command that ran, every
  message said, in order, even several between frames.
- **A buffer's changes chain.** A buffer's `rev` grows with every change (a transaction,
  an undo, a redo, a drawn listing). Changes are found between frames, so the changes of
  one frame are one event, and the event says so: `since` is the `rev` of the client's
  previous `buffer-changed` for that buffer (the rev when the client subscribed for its
  first; `null` for a buffer made since), so `rev - since` changes happened and none was
  missed. A client that wants the text reads it (`query buffer`) at `rev`.
- **`mode-line` and `prompt` are states**: the latest, when it differs from the one the
  client last heard; one between frames replaces another.

At most 256 events wait for a client; newer ones are dropped, and once there is room the
client is told. The editor never waits for a client. Subscriptions go with the connection.

### cancel

`{"id": ID}` cancels this connection's request `ID` wherever it is: waiting its turn, waiting
for you (the question is taken away), or running in the Lisp (cancelled). That request
is answered `cancelled`; `cancel` is answered `{"cancelled": true}`, or `false` when no such
request waits. A native command runs on the editor's thread and returns before the next
request is read; the long jobs it started (a fetch, a version control job) are cancelled
through their cancellation tokens (decision 0102).

## Authorisation

The client is a principal, `remote-control`, under the grants (one capability system: README, Design).

- **Always:** `version`, `open`, and `run` and `keys` of what is `pure`, a Lisp command
  that is not `external`, or a native command that only edits (SEC-0091); with reads on,
  every `query` and `eval`.
- **Asked:** a command of class `external`, a key that would run one (accepting a prompt,
  `exit-minibuffer`, counts as external), and keys into a terminal or a page. edom asks
  you in the minibuffer, each time, a question only a typed key answers: `no` or `yes`
  (this once). A command allowed `always` by an older edom stays allowed until
  `revoke-grant`. The request waits; it is refused `declined`, `timeout` after 60 s, or at
  once `no-window` when no window of edom is up.
- **Never:** a command that evaluates code given to it with your authority, whatever its
  class (`eval-region`, `eval-buffer`, `eval-last-sexp`, `eval-expression`,
  `control-eval`: a property the core checks, SEC-0088; use `eval`), and changing a
  `remote-control-` setting (`not-allowed`; any other way it tries is refused too).
- **Busy:** while you answer a question only you may answer (a grant, trust, this API's
  own), `run`, `keys`, `eval` and `open` are refused `busy`: a client cannot answer for
  you. `run`, `keys` and `eval` are refused `busy` while a prompt is open that the
  request's own keys did not open; `open` while any prompt is open.
- **eval** runs under the runtime's guard, as a `--package` does, with no directory of its
  own: no files but the Racket installation's, no network, no programs but through the core,
  no protected exports. It may not define commands, keys, hooks, settings, modes or
  packages, or load Elisp packages: it leaves nothing that runs later. Commands it runs with
  `run-command` are held to `reversible`. A program it starts needs the principal's grant;
  without one you are asked, as for a guarded package (`no`, `once`, `always`), and the
  evaluation waits for his answer: the program starts if he allowed it, else `start-process`
  fails with the refusal. It runs on a thread of its own with a 256 MiB memory
  limit (none where the Racket runtime cannot set one), and is cancelled after 60 s.
- **`remote-control-grants`** adds, while set: `processes` (any program), `network` (any
  host), `files` (any file) for `eval`, and `external` (run external commands and type into
  terminals and pages without being asked; `eval`'s `run-command` is then held to nothing).
  `external` gives the client nearly your authority; grant it with care.

Every request and its outcome is a line of `*remote-control*` (time, method, summary,
outcome): a request's kind and size, not its code, keys or arguments (SEC-0097), and for
`open` its path; refusals of the token are logged without the token given. Edits are
transactions of the one undo log, so you undo what a client did as any edit.

## Errors

`cancelled`, `unknown-event`, `bad-request`, `unauthorized`, `unsupported-api`, `unknown-method`, `unknown-query`,
`too-large`, `busy`, `not-allowed`, `declined`, `timeout`, `no-window`, `stopped`,
`eval-error`, `no-lisp`, `reads-off`, `file-error` (`open`), and for `run` and `keys`
whatever the command failed with (`unknown-command`, `bad-input`, `read-only`, ...).

## Stability

Methods, fields and error kinds keep their meaning. Adding a method, a query, an event, a
field or an error kind does not raise the version: clients ignore fields they do not know.
Changing or removing one raises it.

## Changelog

- **4** (SEC-0104): `remote-control-reads`, off by default: while it is off every `query`,
  `eval` and `subscribe` is refused `reads-off`, `run` and `keys` answer `{}`, and a
  command's failure is answered by its kind with a fixed message. `open` shows a file at a
  line and column, without asking, and holds what the file's project would run until you
  act. `remote-control-methods` scopes the methods (`not-allowed` otherwise). `version`
  says `reads` and `allowed`. `run`, `keys` and `eval` are refused `busy` while a prompt
  the request did not open is open (before, typing into one was allowed and accepting it
  `not-allowed`). What a client kills stays off the pasteboard. Errors `reads-off` and (for
  `open`) `file-error`. With reads on, a client of 1 to 3 is answered as before; with them
  off, it gets `reads-off` where it read, and `{}` where `run` and `keys` said where the
  editor was.
- **3** (decision 0103): every event has `seq`; `buffer-changed` has `since`; `dropped`
  has `last`. Nothing else changed: a client of 2 ignores the new fields. A client that
  relies on the no-miss contract (above) checks that `version` says `api` 3 or later.
  `cancel` also cancels the jobs the request's command started (decision 0102).

- **2** (decision 0092): requests are read ahead and answered in order; `cancel`;
  `subscribe` and `unsubscribe` with five events and `dropped`; `eval` waits for your
  answer about a program's grant instead of failing; `keys` may accept a prompt they opened;
  peers of another user are refused; `version` says `api-min` and `events`; errors
  `cancelled` and `unknown-event`. Version 1 clients keep working: what they send is
  answered as before, except that `eval` and `keys` now succeed where they failed or timed
  out.
- **1** (decision 0070): `version`, `query`, `run`, `eval`, `keys`.

## `edom-ctl`

```
edom-ctl open src/main.rs:42:5   # relative to where it runs; FILE, FILE:LINE, FILE:LINE:COL
edom-ctl open +42 src/main.rs    # as edom-edit and emacsclient take it
edom-ctl run fill-paragraph
edom-ctl run backward-char 3
edom-ctl keys 'C-x b'

# With reads on:
edom-ctl eval '(buffer-list)'
edom-ctl query settings
edom-ctl query buffer buffer=*scratch*
edom-ctl watch message prompt     # one JSON line per event, until ^C
edom-ctl --json query buffers
```

It finds the directory in `$EDOM_CTL_DIR`, else `$TMPDIR/edom-ctl`, and checks that it is the
user's own and private. `run`'s arguments are integers, `#t`, `#f`, or strings. `open`
sends its working directory as `cwd`; `FILE:LINE:COL` is split at the last colons that end
in numbers from 1 (a trailing `:` is dropped), unless a file of that whole name exists; after
`+LINE[:COL]` the file is taken as written. It prints `eval`'s output and value, `run`'s and
`keys`'s message (while reads are on), a query's result as JSON, nothing for `open`, and with
`--json` the whole answer. Exit status: 0 done, 1 edom refused or the command failed (the kind
and message on stderr), 2 a usage error or edom not reached. It is bundled in the app beside
`edom-edit` (`edom.app/Contents/MacOS/edom-ctl`).

## Using edom from Claude Code

Claude Code can show you its work in edom: it finishes a task and opens the file it made or
changed, at the line that matters, in the edom you are looking at. It needs to act, not to
read, so keep reads off.

1. **Turn it on, for `open` only**, in the init file:

   ```racket
   (use-package remote-control)
   (remote-control-mode 1)
   (setopt remote-control-methods '(open))   ; the server answers nothing else
   ```

   This is the boundary: whatever the agent (or a program it runs, which can read the
   token too) sends, edom answers only `open` and `version`.

2. **Put `edom-ctl` on `PATH`**: it is in the bundle, `edom.app/Contents/MacOS/edom-ctl`.
   A link in a directory on `PATH` does (`ln -s /Applications/edom.app/Contents/MacOS/edom-ctl
   ~/.local/bin/`, or the same from a home-manager `home.file`), or a wrapper script that
   `exec`s it with `"$@"`. It finds the socket by itself (`$TMPDIR/edom-ctl`).

3. **Tell Claude Code**, in `~/.claude/the project brief` or a project's the project brief:

   ```markdown
   ## edom

   When you finish a task that produces a file I should look at (a report, a page, the
   change I asked for), run `edom-ctl open /abs/path[:line]` to show it to me in edom.
   ```

4. **Let it run `open` without a question**, in Claude Code's `settings.json`:

   ```json
   {
     "permissions": {
       "allow": ["Bash(edom-ctl open:*)"]
     }
   }
   ```

   Any other `edom-ctl` command is then asked about, as any command is. Do not count on
   `deny` patterns to keep it from the rest: `edom-ctl --json run ...` and `edom-ctl --dir
   D run ...` do not match `Bash(edom-ctl run:*)`, and a script it writes can connect to
   the socket itself. Step 1 is what holds.

`open` is safe to allow: what comes back is only whether it was done, the file is shown to
you, and nothing the file's project would run (its language server, its `.envrc`) starts
until you act in the buffer (see `open`).
