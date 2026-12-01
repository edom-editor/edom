# Core <-> Lisp protocol

**Version: 29** (the core also accepts versions 3 to 28; section 5)

This file is the source of truth for the contract between the Rust core and the Lisp runtime,
but for the queries and the operations of a batch: those are defined once in the catalogue,
`api/catalogue/*.sexp`, which generates their lists here, their Rust types and their Racket
encoders (`cargo run -p edom-catalogue`, decision 0183). The `protocol/` crate implements the
contract for Rust; `lisp/runtime/wire.rkt` implements it for Racket. A change to the contract
changes this file (or the catalogue) and bumps the version in the same commit. The other
requests and notifications of section 7 are operations of the catalogue too, which says how
each reaches the core (`edom_api::host::dispatch`, decision 0189); their forms stay here.

**The owner**, in this file, is the principal of the person whose edom it is: you, at the
keyboard. Your init files run as the owner, and some questions (a grant, trust in a package)
are owner-only: only a key you type answers them, never Lisp or a remote client.

## 1. Transport

The Lisp runtime is a child process of the host (`lisp-host/`).

1. The host creates a Unix domain socket (stream) at a fresh path and listens on it.
2. The host spawns `racket -U -S <root>/lisp <root>/lisp/runtime/main.rkt --socket <path> [--init <file>]...
   [--package <file>]... [--owner-dir <dir> [--owner-file <sha256>:<path>]... [--owner-cache <dir>]]`;
   `-S <root>/lisp` makes the `elisp-lite`, `control` and `runtime` collections resolve.
3. The runtime connects to the socket. Exactly one connection is accepted.
4. Either side closing the socket ends the session. There is no shutdown message: the host closes
   the socket and kills the child, and the runtime exits when it reads end of file.

The host also sets `EDOM_ROOT=<root>` and removes every inherited variable whose name starts
with `PLT` (`-U` drops the user-specific collections; SEC-0085).
`--init` paths are passed as given, relative to the host's working directory. With no `--init` the
runtime loads `lisp/init/main.rkt`. `--owner-dir` names the owner's configuration directory
(`~/.edom`, links resolved, decision 0035) and each `--owner-file` a file of it the host checked
with its SHA-256: the runtime loads a file of that directory only if it is listed and still
hashes so, from source (never from a `compiled/` directory there), and a module there may
require by path only files there. With `--owner-cache` (a directory the host made and checked,
decision 0052) what such a file compiles to is kept there under a key of its checked digest,
its path, the digests of all the owner's files and edom's Lisp and Racket, and used again only
under that key, after the file was hashed and compared as before.

A sandboxed runtime (`HostConfig::sandbox`, SEC-0108; the spike, not yet the app's) is
started instead as `/usr/bin/sandbox-exec -p <profile> -D ... racket -U -S <root>/lisp
<root>/lisp/runtime/main.rkt --socket-fd 0 ...`, its environment cleared to SEC-0092's list
with its own `TMPDIR`. Its standard input is one end of a connected socket pair, the host
keeping the other: there is no path, nothing to listen on and nothing to accept. The
runtime moves the socket to a descriptor of its own and opens `/dev/null` as its standard
input (decision E10). The frames and the session are the same.

A package in another language (version 29, decision 0193) is a program its manifest,
`edom-package.sexp`, names with `#:runtime (program FILE ARG ...)`. The core starts the
checked copy of FILE as the sandboxed runtime is started, under its own profile
(`lisp-host/sandbox/program.sb`): `/usr/bin/sandbox-exec -p <profile> -D ... FILE
--socket-fd 0 --id-base N ARG ...`, its standard input one end of a socket pair, its
environment cleared to SEC-0092's list with its own `TMPDIR`. It numbers its requests and
handlers from `N` + 1 (as `--id-base` says to a Racket runtime), says `hello` and `ready`
with nothing between, and is then sent `load-package`; every request on its connection is
its package's. It has 10 s to say `ready`.

The child's stdout and stderr are not part of the protocol (the host forwards them to its log).

## 2. Framing

A frame is

```
+----------------+--------------------+
| length: u32 BE | payload: length B  |
+----------------+--------------------+
```

The payload is UTF-8 text holding exactly one s-expression (leading and trailing whitespace is
allowed). The maximum payload length is 16 MiB (`16 * 1024 * 1024` bytes); a larger length is a
protocol error and the receiver closes the connection. So is a payload that is not UTF-8 or not
one datum of the subset below.

## 3. S-expression subset

Both sides must emit only this subset, which Racket's `read` and `write` handle natively.

| Datum   | Syntax                                                                 |
|---------|------------------------------------------------------------------------|
| integer | optional `-`, then decimal digits; must fit a signed 64-bit integer    |
| string  | `"..."` with the escapes below                                         |
| symbol  | `[a-z][a-z0-9-]*` (protocol tags and enum values only, never user data) |
| boolean | `#t`, `#f`                                                             |
| list    | `(` datum* `)`, whitespace separated; `()` is the empty list           |

String escapes a reader must accept: `\\`, `\"`, `\n`, `\t`, `\r`, `\a`, `\b`, `\v`, `\f`, `\e`,
`\uXXXX` (1 to 4 hex digits) and `\UXXXXXXXX` (1 to 8 hex digits). This is what Racket's `write`
produces. The Rust writer emits `\\`, `\"`, `\n`, `\t`, `\r`, writes other control characters
(`< U+0020`, and `U+007F`) as `\UXXXXXXXX` with exactly eight hex digits, and writes everything else
as raw UTF-8.

Lists nest at most 128 deep; both readers reject deeper data.

No floats, dotted pairs, vectors, quote forms, comments or keywords. User-supplied names (commands,
keys, layers, events, properties) are always strings.

## 4. Conventions

- **Messages** are lists `(tag (field value ...) ...)`. Field order is not significant. Receivers
  ignore unknown fields. An unknown tag is answered with nothing and logged (forward compatibility
  for notifications). A malformed request whose `id` is readable is answered with a `bad-message`
  error; a malformed `done` with a readable id fails that invoke; a malformed notification is
  logged and ignored. A malformed request or `done` with no readable id, or a datum that is not a
  message at all, closes the connection, because the other side would wait forever.
- **Pipelining.** Either side may send further messages without waiting for outstanding replies.
  In particular the runtime may write `ops` and then `query` back to back; if the batch is
  rejected the query is still answered, against the unchanged buffer.
- **Positions** are 0-based offsets counted in Unicode scalar values (Racket string indices, Rust
  `char` indices). Ranges are half-open `[start, end)`. Valid positions are `0 ..= point-max`.
  (The elisp-lite layer converts to Elisp's 1-based positions; the protocol never does.)
- **Nodes and buffers.** Everything the core owns is a node of one tree, identified by a
  non-negative integer id assigned by the core; the root is node 0. A node is the root, an
  element (a tag and attributes) or a text leaf. A buffer is a `document` element holding one
  text leaf, and the buffer's id is the leaf's node id, so `(buffer 1)` and node 1 are the
  same thing. Ids are never reused.
- **Tree positions** are `NODE OFFSET` pairs: before character `OFFSET` of text leaf `NODE`.
  For a plain buffer, point is `(buffer-id point)`. A buffer that shows a rendered page holds
  the page's text projection as its text, and a position there names the leaf of the page and
  the offset in it; `position`, `position-at`, `offset-of` and `set-position` translate.
- **Text projection.** The text of a subtree: the text of its leaves in order, one line per
  block element. It is what `(get text NODE)` returns.
- No style or layout information crosses the wire: no computed styles, boxes or pixels.
- **Ids.** `invoke` ids are chosen by the core. Request ids (`ops`, `query`, `define-command`,
  `bind-key`, `subscribe`, `unsubscribe`, `run-command`, `create-buffer`, `process-start`, `process-send`,
  `process-close`, `process-kill`) are chosen by the Lisp side. Each side's ids are unique for
  the session. Process ids are chosen by the core and never reused.
- **Values** (`VALUE` below) are integers, strings, booleans or lists of values.
- **Optional** scalar fields use `()` for "absent".

## 5. Handshake

```
Lisp -> core   (hello (protocol 6) (runtime "racket-cs 9.3"))
core -> Lisp   (welcome (protocol 6))
Lisp -> core   ... define-command / bind-key requests from init files ...
Lisp -> core   (ready)
```

**Versions.** The core speaks version 29 and also accepts a runtime that says 3 to 28 in
`hello`: it then answers in that version and serves it as such a core would. That is safe
because version 4 only adds requests a version 3 runtime never sends and notifications about
processes such a runtime never started, and version 5 adds optional fields an older runtime
leaves out, a notification it never sends, and `grant`, which the core sends only to a
version 5 runtime; version 6 adds optional fields, a request (`label-key`) and a
notification (`message`) an older runtime never sends, and allows `run-command` without an
invoke, which an older runtime never sends either; version 7 adds a query (`packages`) an
older runtime never sends; version 8 adds a request (`unbind-key`) an older runtime never
sends; version 9 adds a request (`define-package`) an older runtime never sends; version 10
adds a request (`define-setting`) and a query (`setting`) an older runtime never sends, and a
notification (`setting`) the core sends only about settings a version 10 runtime defined, and
only to such a runtime; version 11 adds optional fields to `subscribe` and requests
(`unsubscribe`, `define-mode`) an older runtime never sends, and `hook` messages with `handlers`, which the
core sends only for handlers a version 11 runtime subscribed; version 12 adds
`load-package`, which the core sends only to a version 12 runtime, and `package-loaded`, its
answer; version 13 adds requests (`advise`, `unadvise`, `define-derived-mode`), a query
(`major-mode`) and optional fields (`subscribe`'s `buffer`, `run-command`'s `original`) an
older runtime never sends, and `invoke`'s `advice` and the `advice-state` notification, which
the core sends only for advice a version 13 runtime added; version 14 adds a request
(`read-from-minibuffer`), a query (`setting-type`) and optional fields (`advise`'s `depth`
and new `how`s, `define-derived-mode`'s `body`) an older runtime never sends, and the core
runs `run-mode-body` only for a mode a version 14 runtime defined with a body; version 15
adds a query (`region`), `read-from-minibuffer` outside an invoke and its optional fields
(`package`, `dir`, `default`) and kinds (`secret`, `file`, `directory`, `char`), none of which
an older runtime sends; version 16 adds fields to `hook` (`invoke`, `buffer`), which the core
sends only to a version 16 runtime, and optional fields an older runtime never sends
(`define-mode`'s `body` and `init-value`, `message`'s `echo`); version 17 adds queries an
older runtime never sends; version 18 adds a request (`define-face`) an older runtime never
sends; version 19 adds the transaction source `disk`, which the core sends only to a version
19 runtime (an older one is sent `native` for it, as before); version 20 adds `query`'s
optional `invoke`, which an older runtime never sends; version 21 adds the optional
`package` of `ops` and `query`, and sends `package` with `read-from-minibuffer` and
`run-command` inside an invoke too. An older runtime's requests that name no package are
the owner's only where their invoke proves it (a command the owner's key ran); in a hook's
run, remote control's `eval` and outside any invoke they are `(unknown)`'s
(spec/security/principals.md#R57, SEC-0166); version 22 adds `invoke`'s optional `chain`,
which an older runtime ignores, `create-buffer`'s optional `package` and the notification
`chain`, which an older runtime never sends (its `create-buffer` naming no package is shown
only for the owner's proven command); version 23 adds the `library-approval` query, which
an older runtime never sends; version 24 adds the `net` request, which an older runtime
never sends; version 25 adds `read-from-minibuffer`'s kind `file-for-writing`, which an
older runtime never sends; version 26 adds requests (`define-function`, `call`) and a
query (`fboundp`) an older runtime never sends, `invoke`'s `function`, which the core sends
only for a function a version 26 runtime defined, `done`'s value, which the core reads as
nil when it is absent, and the value at the end of `run-command`'s reply, which the core
sends only to a version 26 runtime (an older one gets `(REV PROMPT)`); version 27 adds
`advise`'s optional `label` and `source`, which an older runtime never sends (its advice has
no name the core knows and no source), and `invoke`'s `advice` on a function's invoke, which
a version 26 runtime already combines as it does a command's; version 28 adds requests
(`define-hook`, `run-hook`, `provide-service`, `service-set`) and a query (`hookp`) an older
runtime never sends, and the hooks packages define, whose `hook` messages reach an older
runtime as any named event's do when it subscribed to one; version 29 adds a query
(`api-info`) an older runtime never sends. Any other
version is a mismatch: there is no further
negotiation. The core answers `(welcome (protocol N))` with its own version `N` and closes the
connection; the host reports a handshake error naming both versions
and kills the child. A runtime that receives a `welcome` for a version it does not speak, or
whose connection closes before any `welcome` (what a version 1 core does), stops with a
handshake error that names the versions and exits with status 1. Neither side sends anything
else on that connection.

The core does not send `invoke` before `ready`. The host waits for `ready` with a startup
timeout, except that a `read-from-minibuffer` outside an invoke before `ready` (an init file
asking the owner something, version 15, decision 0094) ends the wait: the editor must run for
the owner to answer. The runtime goes on serving events (`invoke`s for the commands defined
so far among them) while that init file waits, loads the rest of the init files once it has
its answer, and then sends `ready`, which the core takes as it would have during the
handshake: the settings the init files no longer set are reset, and what they declared with
use-package is loaded. Until then the init files' packages may still run commands outside an
invoke (version 6).

Between `hello` and `ready` the runtime may send any request (`ops` and `query` included) and
`gc-pause`, and need not wait for `welcome` or for replies before sending `ready`. Every request is
still answered.

## 6. Core -> Lisp

### invoke

```
(invoke (id 7) (command "upcase-word") (args ()) (buffer 1) (point 12) (point-max 40) (rev 5)
        (focus 1) (prefix-arg ()) (deadline-ms 4))
```

Run a command previously registered with `define-command`. `args` is a list of values, `prefix-arg`
is an integer or `()`. `point`, `point-max` and `rev` are the buffer's point, length and revision
when the invoke was sent, and `focus` is the focused node: the buffer's own leaf, or the node of
a rendered page that point is in. `deadline-ms` is advisory for the Lisp side: it is the budget after which
the core stops waiting and treats the command as running in the background (section 9). The Lisp
side must eventually answer with exactly one `done` carrying the same id.

The core may send an `invoke` while an earlier one is still running (section 9). The runtime runs
invokes one at a time in arrival order, so a later invoke waits behind a background command.
The runtime may track point and point-max from the values the invoke carried through its own
edits instead of querying them, and names `rev` as the base of its first batch (see `ops`).
An invoke that arrived while another was running or queued was sent before those commands
edited: the runtime does not use its `point`, `point-max` and `rev`, and asks instead.

```
(invoke (id 8) (command "upcase-word") (args ()) (buffer 1) (point 12) (point-max 40) (rev 6)
        (focus 1) (prefix-arg ()) (deadline-ms 4) (request 50))
```

An invoke with a `request` field serves the `run-command` request with that id (section 7):
a Lisp command asked the core to run a command, and the command is a Lisp command. Such an
invoke does not wait its turn. The command that sent the request is waiting for its reply,
and the runtime runs the invoke then, on the same thread, inside that wait: commands nest
and never run side by side. Its `point`, `point-max` and `rev` are current, because the
waiting command sent its queued edits before it asked. The runtime answers `done` as for any
invoke, and the core then answers the request. If nobody waits for the request any more (the
command that sent it has ended or was cancelled, or the id is not one the runtime sent), the
runtime does not run the invoke and answers `(done (id 8) (error "cancelled" ...))`. The
field is absent, or `()`, for an invoke that a key or `M-x` started.

```
(invoke (id 9) (command "forward-char") (args ()) (buffer 1) (point 0) (point-max 3) (rev 2)
        (focus 1) (prefix-arg ()) (deadline-ms 4) (advice 7 8))
```

Version 13 (decision 0060): `advice` names the advice to run around the command, the
runtime's handler ids from `advise`, outermost first; it is absent when the command runs as
defined. The core sends it for every run of an advised command, native or Lisp, from a key,
`M-x`, a prompt or `run-command`, leaving out advice whose file's package is disabled. The
runtime combines the advice (`:around` gets the original and the invoke's `args`, `:before`
and `:after` the `args`, `:override` replaces the original; version 14 adds Emacs's other
combinators, section 7 `advise`) and runs the command's own
definition innermost: a Lisp command's body, or for a native command (which the runtime does
not know) a `run-command` of it with `original`. The invoke is held to the advised command's
effect class (section 8), so advice can do no more than the command may.

```
(invoke (id 10) (command "toy-greet") (args ("Ada")) (buffer 1) (point 0) (point-max 3) (rev 2)
        (focus 1) (prefix-arg ()) (deadline-ms 50) (request 49) (function #t))
```

Version 26 (decision 0184): `(function #t)` names a function of the export registry the
runtime defined (`define-function`), not a command: the runtime calls it with `args` as the
package that defined it, and `done` carries its value. With `request` it serves that `call`
(section 7), run as an invoke for a `run-command` is, inside the caller's wait; without, it
is a call from Rust, which nothing waits for. Its `chain` is the caller's with the
function's package added, and its requests are held to it; its class is the weaker of the
function's and the caller's.

Version 27 (decision 0185): a function's invoke carries `advice` as a command's does: the
Lisp advice of this runtime on the function, outermost first, which the runtime combines
around the function's own definition.

### cancel

```
(cancel (id 7))
```

A notification; no reply. Asks the runtime to stop the invoke with that id, which has not
answered `done`. If the command is running, the runtime stops it at its next safe point, drops
the edits it had queued and not yet sent, and answers `(done (id 7) (error "cancelled" ...))`.
If the invoke is still waiting behind another, it never starts and gets the same `done`. If it
has already finished, or the id is unknown, the message is ignored; a `done` that crossed the
`cancel` on the wire is the invoke's answer. Batches the command had already sent stay applied
and can be undone. The host sends `cancel` for the commands running in the background when
`keyboard-quit` (`C-g`) runs.

The core cancels only invokes that a key or `M-x` started. If that command is waiting on a
`run-command` whose command is a Lisp command, the runtime stops the innermost command that
is running, answers its `done` with `cancelled`, and goes on outwards until the cancelled
invoke itself has answered: one `done` per invoke, innermost first. A native command run by
`run-command` is not interrupted; it has returned before the core reads the next message.

### reply

```
(reply (id 31) (ok VALUE))
(reply (id 31) (error "out-of-range" "delete 5..9 but point-max is 7"))
```

Answers one Lisp request (`ops`, `query`, `define-command`, `bind-key`, `subscribe`,
`unsubscribe`, `run-command`, `create-buffer`, `read-from-minibuffer`). Every such request
gets exactly one reply. Replies to one connection are sent in request order, with two
exceptions: the reply to a `run-command` whose command is a Lisp command is sent when that
command's invoke is done, after the replies to the requests the nested command made; and the
reply to a `read-from-minibuffer` is sent when the owner answers (section 7).

### hook

```
(hook (event "after-change")
      (txn (buffer 1) (rev 42) (source "user") (kind edit) (changes 1) (tree)))
(hook (event "after-change")
      (txn (buffer 1) (rev 43) (source "native") (kind undo) (changes 0)
           (tree (removed 15 9) (attr 12 "class"))))
```

A notification; no reply. The one event is `"after-change"`: a transaction was logged. The core
sends it only after the runtime has asked with `subscribe`, once per transaction, after the key
or the batch that made it has been handled. Batches that only move point are not reported.

- `buffer`: the buffer whose text changed or whose document holds the nodes that changed; `()`
  when the nodes are in no buffer's document. `rev` is that buffer's revision afterwards (0
  without a buffer).
- `source`: `"user"`, `"native"`, `"lisp"` or, from version 19, `"disk"`: the text came from
  the buffer's file (`revert-buffer`, or auto-revert after the file changed on disk,
  FILES-0016). Undo and redo are `"native"`.
- `kind`: `edit`, `undo` or `redo`.
- `changes`: how many changes to text and text properties the transaction made.
- `tree`: its changes to the tree, in order, as the tree is afterwards: `(inserted NODE PARENT)`,
  `(removed NODE PARENT)`, `(moved NODE NEW-PARENT)`, `(attr NODE "name")`. An undo reports the
  inverse changes in reverse order.

The Lisp side must tolerate hooks for events it does not handle. Handlers run between commands,
never during one (but see version 16 below: from then on they run as an invoke of their own).

```
(hook (event "after-change") (txn ...) (handlers 3 5))
(hook (event "after-save-hook") (handlers 2) (args 12))
(hook (event "auto-fill-mode-hook") (handlers 4) (args 12 #t))
```

Version 11 (decision 0056): a handler subscribed by id (`subscribe` with `handler`) gets the
events it asked for and no others. `after-change` (the event `after-change-functions`) then
carries `handlers`, the handlers to run, and is not sent when none runs now. Any other event
is a named one: `handlers` and `args`, the event's arguments in the order describe-variable
lists them (`after-save-hook`: the buffer; `trust-declined-functions`: the directory; a minor
mode's `NAME-hook`: the buffer and whether the mode is on). The events are the core's
(`post-command-hook`, `kill-buffer-hook`, `find-file-hook`, `after-save-hook`,
`after-set-visited-file-name-hook`, `auto-mode-hook`, `after-rename-file-hook`,
`after-write-file-hook`, `trust-changed-hook`, `trust-declined-functions`,
`terminal-command-end-hook`, `embark-after-export-hook`, `files-changed-hook`,
`window-configuration-change-hook`, `window-selection-change-functions`, `focus-in-hook`,
`after-mode-change-hook`) and each minor mode's `NAME-hook` (and, version 16, `NAME-on-hook`
and `NAME-off-hook`, with the buffer); describe-variable lists and describes them. A handler
of a file that is a disabled package's (decision 0050) is left out while the package is
disabled. Events are sent once the command or batch that caused them is done, in the order
they happened. `handlers` lists a buffer's own handlers first, then the global ones, each in
the order they were added; the runtime runs them in that order.

```
(hook (event "prog-mode-hook") (handlers 4 6) (args 3) (invoke 41) (buffer 3))
(hook (event "after-change") (txn (buffer 1) ...) (handlers 3) (invoke 42) (buffer 1))
```

Version 16 (decisions 0121, 0122): **a hook's run is an invoke.** To a version 16 runtime
every `hook` that names handlers also carries `invoke`, an id the core chose for this run
of the hook's functions, and `buffer`, the buffer current while they run: the buffer the
event's first argument names (for `after-change`, the transaction's), else the buffer
current when it fired. The runtime runs the functions as it runs a command's body, with
that buffer current, and names the invoke in their requests: so they read and edit the
buffer (`ops` with that `invoke`, one undo step of their own), run commands (`run-command`
with that `invoke`, section 7), make buffers and ask the owner (`read-from-minibuffer`) as
a command does, and start programs. When all have run it answers `(done (id N))`, or with
an error if the run as a whole failed (a function's own failure is the runtime's to report:
it sends a `message`). The core does not wait for it: there is no budget, and keys and
other messages go on. The run is held to `external` (section 8); a program it starts, or a
prompt it opens, is the package's of the function that asks (the request's `package`), as
outside a command. `cancel` stops a run as it stops a command. What the functions of
`after-change-functions` change, by an edit or a command they run, is not reported to them
again (Emacs's `inhibit-modification-hooks`). Commands a run (or any Lisp command) runs do
not make `post-command-hook` run for the Lisp; the core runs it once a Lisp command a key
or `M-x` started has answered `done`.

### process-output, process-exit

```
(process-output (process 3) (stream stdout) (data "line one\nline t"))
(process-exit (process 3) (code 0))
(process-exit (process 4) (code ()))
```

Notifications (version 4); no reply. A process the runtime started (`process-start`) printed
`data` on `stream` (`stdout` or `stderr`), or ended with exit status `code`, which is `()` when a
signal ended it (`process-kill` does). The output is decoded as UTF-8 (invalid bytes become
U+FFFD; a character is never split between two messages) and comes in arrival order per stream;
consecutive output is joined and sent once per pump, in pieces of at most 1 MiB, so it bears no
relation to the child's writes or lines. `process-exit` follows all output of its process and
nothing follows it. The core sends these only for processes this connection started. The
runtime runs the callbacks they are for between commands, like hook handlers.

### grant

```
(grant (package "pkg/fetch.rkt") (kind net) (target "example.com") (always #t))
```

A notification (version 5); no reply. The owner granted `package` access of `kind` (`net`: a
host; `file`: a directory and everything below it) to `target`, for good if `always`, else
until the runtime ends. Sent after an `access-refused` was answered yes, and for every grant
kept for good once the core has read them. The runtime holds the packages it loaded with
`--package` to what they were granted (`docs/design/decisions/security.md` SEC-0070).

### setting

```
(setting (name "toy-width") (value 100))
```

A notification (version 10); no reply. The global value of a setting the runtime defined
(`define-setting`) changed: `setopt`, `list-settings`, `reload-init` putting it back. The
runtime serves it in turn with invokes and hooks; an Elisp option's variable is set to it
(`customize-set-variable`), so the library sees the setting's value.

### load-package

```
(load-package (name "foo") (dir "/Users/me/Library/Application Support/edom/packages/foo/46f9cab983af3fcb3e1a0615a579b7e894910e84")
              (main "foo.rkt")
              (files ("foo.rkt" "9f86d0...") ("lib/util.rkt" "2c26b4..."))
              (grants ("net" "api.example.com")))
```

A notification (version 12, decision 0065); the runtime answers with `package-loaded`. Load
the package `use-package` fetched into `dir` and the owner trusted, as the guarded package
`name` (SEC-0070's guard, with `dir` its own directory): `main` is its file, relative to
`dir` (a `#lang control` module, or an Elisp library when it ends in `.el`). `files` lists
every file of `dir` (paths relative to it, with `/`; `.git` left out) with its SHA-256 in
hexadecimal, as the core hashed them when the owner trusted the content. The runtime:

- refuses the load if a file below `dir` is not listed, or a listed file is missing or has
  other bytes;
- from then on reads every module of `dir` from its source (never from a `compiled/`
  directory) and hashes it again as it reads it, refusing one whose bytes changed;
- runs it, and what it later runs, as `name`: its requests (`define-command`,
  `define-setting`, `subscribe`, `process-start`, ...) carry `name` as their `package`, and
  the host accepts `name` from then on as a package it had loaded;
- holds it to `grants` (`net` hosts and `file` directories, as `grant` sends them) and to
  those `grant` sends later.

Sent only to a version 12 runtime, between commands; the runtime serves it in turn with
invokes and hooks.

## 7. Lisp -> core

### hello, ready

See section 5.

### done

```
(done (id 7) (ok))
(done (id 7) (ok ("hi" #t)))
(done (id 7) (error "elisp-error" "Wrong type argument: stringp, 3"))
```

Version 26: `ok` may carry the value the command or function returned (`(ok)` is nil): what
the `run-command` or `call` it serves answers. A command's value that has no form here is
sent as nil; a function's is an error.

Completes the `invoke` with that id. On `error`, the core rolls back nothing by itself: batches the
command already sent stay applied (they are in the undo log) and the error text is shown to the user.
Edits the runtime had queued but not yet sent when the command failed are dropped. A `done` for an
unknown or already completed id is ignored.

### ops

```
(ops (id 32) (invoke 7) (buffer 1) (base 5)
     (list (delete 8 12) (insert 8 "WORD") (set-point 12) (set-prop 8 12 "face" "bold")))
(ops (id 33) (invoke 7) (buffer 1)
     (list (insert-node 9 0 (element "p" (("class" "note")) (text "see ") (element "b" () (text "this"))))
           (set-attr (new 0) "id" "n")
           (move-node 14 (new 0) ())
           (remove-node 15)))
```

A batch applied atomically as **one transaction** in the core's log. Operations apply in order and
each sees the result of the previous one. If any operation is invalid, none is applied (tree
operations included: nodes the batch inserted are gone again) and the reply is an error. `invoke`
is the id of the `invoke` this batch belongs to, or `()` if none. All transactions carrying the
same invoke id form **one undo step**. The batches of an invoke that serves a `run-command`
join the undo step of the invoke that a key started, together with what native commands run
by `run-command` changed.

`package` (version 21) is the package whose code made the batch, as the runtime names
packages; the runtime sends it with every batch, and a batch holds one package's
operations. The batch is applied for whoever the request is (below, [Whose a request
is](#whose-a-request-is)).

`base` is optional: the revision the batch was made for. If the buffer's revision is anything
else, something changed the buffer since the sender last looked, and the batch is refused with
the error kind `stale`. Without `base` the batch applies to the buffer as it is. The runtime
sends `base` with every batch of an invoke.

Text operations act on the text leaf `buffer`. That is usually a buffer, but any text leaf will
do: inline text of a page is edited the same way, and the page's projection follows.

<!-- generated: catalogue ops -->
<!-- Generated by edom-catalogue from api/catalogue/*.sexp (decision 0183): edit the catalogue. -->

| Operation | Meaning | Answer | Since |
|---|---|---|---|
| `(insert POS "TEXT")` | Insert `text` at `pos`. | `nil` | 1 |
| `(delete START END)` | Delete `[start, end)`. | `nil` | 1 |
| `(set-point POS)` | Move point. | `nil` | 1 |
| `(set-prop START END "NAME" VALUE)` | Set text property `name` of `[start, end)` to `value`; a `value` of `()` ([`Value::nil`]) removes the property. | `nil` | 1 |
| `(set-position NODE OFFSET)` | Move point of the batch's buffer to a tree position. | `nil` | 2 |
| `(insert-node PARENT INDEX CONTENT)` | Build `content` under `parent` at `index`; an `index` of `()` (`None`) appends. | `nil` | 2 |
| `(remove-node NODE)` | Remove `node` and everything below it. | `nil` | 2 |
| `(move-node NODE PARENT INDEX)` | Move `node`, with everything below it, to `index` among `parent`'s children. | `nil` | 2 |
| `(set-attr NODE "NAME" VALUE)` | Set attribute `name` of element `node`; a `value` of `()` (`None`) removes it. | `nil` | 2 |
<!-- end generated -->

`CONTENT` is `(text "...")` or `(element "tag" (("attr" "value") ...) CONTENT ...)`. A node
operand is a node id or `(new K)`: the top node created by the `K`-th `insert-node` of the same
batch, counting from 0. Tree operations may name nodes anywhere in the tree, not only in
`buffer`'s document. Text leaves can be inserted under any element except a `document` (that
would be a second buffer leaf). Buffers, workspaces and the root cannot be removed or moved
this way (`cannot-remove`).

Point adjusts through edits like an Emacs marker that advances on insertion: an insert at or before
point moves point right by the inserted length; a delete before point moves it left; a delete
spanning point moves it to `START`.

Reply: `(ok (REV (NODE ...)))` where `REV` is the buffer's new revision number (an integer that
increases with every successful batch on that buffer, with every undo or redo, and, for a buffer
that shows a rendered page, whenever a change to the page changes its projection) and `NODE ...`
are the ids of the top nodes the batch's `insert-node` operations created, in order. A batch that only moves point
bumps the revision but is not an undo step. Property changes are undoable like text. Text inserted
strictly inside a property's range inherits the property; text inserted at either edge does not.

The runtime does not send empty batches and may split a large one into several with the same
invoke id.

Errors: `unknown-buffer`, `out-of-range`, `bad-message`, `stale`, `read-only`, `unknown-node`,
`not-a-container`, `not-an-element`, `cannot-remove`.

### query

```
(query (id 33) (buffer 1) (get buffer-substring 0 5))    ; -> (ok "hello")
(query (id 34) (buffer 1) (get point))                    ; -> (ok 12)
(query (id 35) (buffer 1) (get point-max))                ; -> (ok 40)
(query (id 36) (buffer 1) (get char-after 3))             ; -> (ok 108), or (ok ()) at point-max
```

`char-after` returns the Unicode scalar value as an integer. Queries observe every batch sent
before them on the same connection.

Every query, as the catalogue defines it (decision 0183); what each answers is described
below:

<!-- generated: catalogue queries -->
<!-- Generated by edom-catalogue from api/catalogue/*.sexp (decision 0183): edit the catalogue. -->

| Query (`get`) | Meaning | Answer | Since |
|---|---|---|---|
| `(buffers)` | Every buffer, as `(ID "name")` pairs in creation order. | `value` | 3 |
| `(fboundp "NAME")` | Whether `name` is a function of the export registry (version 26, decision 0184): what elisp-lite's `symbol-function` and the control Lisp's calls of a name they do not define fall back to. | `bool` | 26 |
| `(hookp "NAME")` | Whether `name` is a hook a Lisp function may be added to (version 28): the core's, a mode's, or one a package defined (`define-hook`, `Ed::define_hook`). | `bool` | 28 |
| `(major-mode)` | The buffer's major mode and the modes it derives from, nearest first (version 13, decision 0061): `("helia-mode" "typst-ts-mode" "text-mode" "fundamental-mode")`. | `(list-of string)` | 13 |
| `(packages)` | Every package (version 7, decision 0039), as `("name" "kind" "version" ENABLED (("key" VALUE) ...))` lists by name. | `value` | 7 |
| `(api-info)` | The catalogue as data (version 29, decision 0193), as Neovim's `nvim_get_api_info`: the protocol version, the types, and every operation a runtime reaches over the wire (its name, group, wire kind, arguments and their types, what it returns, its effect class, the check that decides it, the grants a guarded principal needs, how it answers, its version and its doc), so that a client library in another language can be generated. | `value` | 29 |
| `(library-approval "PATH")` | Whether the Elisp library at `path` (a file, or a directory holding one) may run as the owner (version 23, spec/security/principals.md#R70): the owner's runtime asks before `elisp-package` loads it. | `value` | 23 |
| `(setting "NAME")` | The value of a setting (version 10, decision 0055): the core's (`fill-column`), a package's (`helia-author`) or one the Lisp defined, in the query's buffer when the buffer has its own. | `value` | 10 |
| `(setting-type "NAME")` | A setting's type, as the Lisp writes it: `"(choice auto paper ember)"`, `"int"` (version 14, decision 0079), so that the Lisp reads a choice back as a symbol. | `string` | 14 |
| `(buffer-substring START END)` | The text of the buffer from `start` to `end`, without its properties. | `string` | 1 |
| `(point)` | Point of the buffer. | `position` | 1 |
| `(point-max)` | The end of the buffer's text: its length. | `position` | 1 |
| `(char-after POS)` | The character at `pos` as its Unicode scalar value, or `()` at the end of the buffer. | `(or int nil)` | 1 |
| `(rev)` | The buffer's revision. | `size` | 2 |
| `(text-property POS "NAME")` | The value of text property `name` at `pos`, or `()`. | `value` | 2 |
| `(region)` | The region (version 15, decision 0095): `(START END)`, the selection of evil's visual state in the buffer, or `()` when there is none (Emacs's `region-beginning` and `region-end`, `use-region-p`). | `value` | 15 |
| `(search "REGEXP" FROM BOUND BACKWARD)` | An Emacs regular expression searched for in the buffer's text (version 17, decision 0139): forward from `from` to `bound` (the end without one), or backward from `from` to `bound` (the start without one), the match not reaching past `from`; case folded as the buffer's `case-fold-search` says. | `value` | 17 |
| `(looking-at "REGEXP" POS)` | Whether `regexp` matches at `pos` (version 17, Emacs's `looking-at`): the match's groups as [`Query::Search`] answers them, or `()`. | `value` | 17 |
| `(looking-back "REGEXP" POS LIMIT)` | Whether a match of `regexp` ends at `pos`, starting at `limit` or after (version 17, Emacs's `looking-back`): the groups, or `()`. | `value` | 17 |
| `(forward-line POS N)` | Emacs's `forward-line` from `pos` (version 17): `(POSITION SHORTAGE)`. | `value` | 17 |
| `(line-end POS)` | The end of the line `pos` is on, before its newline (version 17). | `position` | 17 |
| `(line-number POS)` | The number of the line `pos` is on, from 1 (version 17, Emacs's `line-number-at-pos`). | `size` | 17 |
| `(count-lines START END)` | Emacs's `count-lines` of the range (version 17). | `size` | 17 |
| `(overlay ID)` | Where overlay `id` of the runtime's is in the buffer now, `(START END)`, or `()` when it is gone (version 17). | `value` | 17 |
| `(position)` | Point as a tree position: `(NODE OFFSET)`. | `value` | 2 |
| `(position-at POS)` | The tree position of offset `pos` of the buffer's text: `(NODE OFFSET)`. | `value` | 2 |
| `(offset-of NODE OFFSET)` | The offset in the buffer's text of a tree position, or `()` if it is not in the buffer's document. | `(or position nil)` | 2 |
| `(focus)` | The focused node of the buffer. | `node` | 2 |
| `(document)` | The buffer's `document` element. | `node` | 2 |
| `(node NODE)` | Everything about one node, as a list of `("key" VALUE)` pairs. | `value` | 2 |
| `(text NODE)` | The text projection of the subtree at `node`. | `string` | 2 |
| `(element-by-id ROOT "ID")` | The first element at or below `root` whose `id` attribute is `id`, or `()`. | `(or node nil)` | 2 |
| `(elements ROOT MATCHING ATTRS LIMIT AFTER)` | The elements below `root` (`None`: the buffer's document) that `matching` selects, in document order, at most `limit` of them, starting after node `after`. | `value` | 3 |
<!-- end generated -->

`api-info` (version 29, decision 0193) answers the catalogue as data, as Neovim's
`nvim_get_api_info` does, so that a client library in another language can be generated
from a running edom:

```
(query (id 1) (buffer 1) (get api-info))
;; -> (ok (("protocol" 29) ("min-protocol" 3) ("max-frame" 16777216)
;;         ("types" ("int" "size" "bool" "string" ...))
;;         ("operations"
;;          ((("name" "insert") ("group" "text") ("wire" "op")
;;            ("args" (("pos" "position") ("text" "string"))) ("returns" "nil")
;;            ("effect" "reversible") ("decide" "batch") ("grants" ()) ("answer" "sync")
;;            ("since" 1) ("doc" "Insert `text` at `pos`. ..."))
;;           ...))))
```

Every query (`wire` `query`), operation of a batch (`op`), request (`request`, answered with
a `reply`) and notification (`notification`) a runtime sends is there, in the catalogue's
order; what only Rust calls is not. A type is a string (`"position"`) or a list
(`("or" "int" "nil")`, `("list-of" "string")`); `returns` is `()` for a notification.
`decide` names the check the core makes for a guarded principal, and `grants` the kinds
of grant such a principal needs, a power naming the target (`("process")` for
`process-start`). It is the interface, the same for every edom of this version, and holds
nothing of the owner's: it is answered to every principal, guarded packages included.

From version 20 a query made while an invoke's code runs carries `(invoke ID)`: the core
answers it for that invoke's principal (spec/security/principals.md#R48). A guarded
principal (a package that is not the owner's, remote control's `eval`) is refused the text,
nodes and attributes of a web page, and of a page's field-edit buffer, with `effect-denied`
unless the owner granted it that site (a `page` grant, the page's host), and is never given a
`private` page's (spec/web/browser-security.md#R29); the refusal asks the owner about the
grant between commands. `point`, `point-max`, `rev`, `position`, `region`, `focus`,
`buffers`, `packages`, `api-info`, `setting`, `setting-type` and `major-mode` read no page.

From version 21 a query also carries `(package NAME)`, the package whose code asks, and a
query naming an invoke that has ended is refused with `not-running`.

#### Whose a request is

Every request is made for a principal: the owner, a guarded package, remote control, or
`(unknown)`, which has no rights (SEC-0091, SEC-0166, spec/security/principals.md#R57).
The core decides it from the request's `package` and `invoke`, and takes it to be the
owner's only when that is proven:

1. A package that is not the owner's code (a guarded package, `remote-control`, a name
   this core did not have the runtime load) is what the request is made for, whatever
   invoke it names.
2. Else a live invoke whose principal is known says: the owner's for a command the
   owner's key ran, the package's for a guarded package's command, the principal that ran
   an owner's command for it.
3. Else (no invoke, or the run of a hook's functions, or remote control's `eval`, whose
   code is many packages') a request naming one of the owner's init files is the owner's,
   and one naming nothing is `(unknown)`'s. In the sandboxed runtime nothing is the
   owner's.

```
(query (id 40) (buffer 7) (get buffer-substring 0 5) (invoke 3))
    ; -> (reply (id 40) (error "effect-denied" "mail-tool may not read the web pages of mail.example unless you allow it"))
```

About the buffer, its properties and positions:

```
(query (id 37) (buffer 1) (get rev))                      ; -> (ok 5)
(query (id 38) (buffer 1) (get text-property 9 "face"))   ; -> (ok "bold"), or (ok ()) if unset
(query (id 39) (buffer 1) (get position))                 ; -> (ok (14 3)): point as NODE OFFSET
(query (id 40) (buffer 1) (get position-at 0))            ; -> (ok (12 0))
(query (id 41) (buffer 1) (get offset-of 14 3))           ; -> (ok 9), or (ok ()) if not in this buffer
(query (id 42) (buffer 1) (get focus))                    ; -> (ok 14)
(query (id 43) (buffer 1) (get document))                 ; -> (ok 2): the buffer's document element
```

About any node. `buffer` is still required as a field but is not consulted:

```
(query (id 44) (buffer 1) (get node 13))
   ; -> (ok (("kind" "element") ("name" "") ("authority" "mirrored") ("parent" 9)
   ;          ("children" (14)) ("tag" "a") ("role" "link") ("attrs" (("href" "x")))))
(query (id 45) (buffer 1) (get text 9))                   ; -> (ok "one two"): the text projection
(query (id 46) (buffer 1) (get element-by-id 2 "main"))   ; -> (ok 9), or (ok ())
```

`node` answers with a list of `("key" VALUE)` pairs; receivers ignore keys they do not know.
Every node has `kind` (`"root"`, `"element"` or `"text"`), `name` (a buffer's or workspace's
name, mostly empty), `authority` (`"owned"`, `"mirrored"` or `"bridged"`), `parent` (an id, or
`()` for the root) and `children` (ids in order). An element also has `tag`, `role` (a role name
such as `"link"`, `"heading"`, `"document"`, or `()`) and `attrs` (`("name" "value")` pairs in the
order they were set). A text leaf has `length` and `buffer` (whether it is a buffer).
`element-by-id` searches at and below the given root in document order.

The buffers:

```
(query (id 54) (buffer 1) (get buffers))
   ; -> (ok ((1 "*scratch*") (17 "notes") (23 "*outline*<2>")))
```

`(ID "name")` for every buffer, in creation order. The minibuffer is not listed. `buffer` is
required as a field and not consulted.

The packages (version 7, decision 0039):

```
(query (id 58) (buffer 1) (get packages))
   ; -> (ok (("envrc" "native" "0.1.0" #t (("on" #f)))
   ;         ("helia" "native" "0.1.0" #t (("default-root" "/Users/me/notes") ...))))
```

`(NAME KIND VERSION ENABLED SETTINGS)` for every package the core knows, by name: `KIND` is
`"native"` (a crate under `packages/` compiled into edom), or, from version 9, `"lisp"` or
`"elisp"` (a package the runtime declared with `define-package`, whose settings, from
version 10, are those it defined with `define-setting`);
`SETTINGS` holds each setting the
package's manifest declares with its value now (the default where none was set, `()` for
unset). Enabling, disabling and setting are the native commands `package-enable`,
`package-disable` and `package-set`, run with `run-command`.

The value of a setting (version 10, decision 0055):

```
(query (id 59) (buffer 1) (get setting "fill-column"))     ; -> (ok 72)
(query (id 60) (buffer 0) (get setting "helia-author"))    ; -> (ok "me")
```

`NAME` is one of the core's settings, a package's `PACKAGE-NAME` (native or Lisp, decision 0133) or one a
Lisp file defined with `define-setting`. For a setting a buffer may have its own value of, the
value is `buffer`'s; a buffer that does not exist (the runtime sends 0 outside an invoke) reads
the global value. Unset is `()`. Errors: `bad-input` (no such setting; a disabled Lisp package's
settings are not there). The control Lisp's `symbol-value`, and the names `define-setting`
binds, read a setting this way each time, so a changed value is seen at once.

A setting's type, as the Lisp writes it (version 14, decision 0079):

```
(query (id 62) (buffer 0) (get setting-type "display-line-numbers-type"))
   ; -> (ok "(choice t absolute relative visual)")
```

The type is a string: `bool`, `int`, `number`, `string`, `path`, `size`, `value`,
`(choice NAME ...)`, `(list-of TYPE)`, `(or TYPE ...)`. The runtime asks once per setting it
did not define, and reads a value that is one of a choice's names back as a symbol (the wire
has no symbols for user data). Errors: `bad-input` (no such setting).

The buffer's major mode and the modes it derives from, nearest first (version 13, decision
0061); `()` for a buffer with none:

```
(query (id 61) (buffer 1) (get major-mode))   ; -> (ok ("toy-mode" "text-mode" "fundamental-mode"))
```

The buffer's region (version 15, decision 0095): the selection of evil's visual state in it,
or else, since decision 0141, the active Emacs region (between point and the mark while the
mark is active), as `(START END)`, half-open offsets with `START <= END`; `()` when there is
neither (Emacs's `region-beginning`, `region-end` and `use-region-p`):

```
(query (id 63) (buffer 1) (get region))   ; -> (ok (0 5)), or (ok ())
```

Whether the Elisp library at `PATH` (a file, or a directory holding one) may run as the
owner (version 23, spec/security/principals.md#R72): asked only by the owner's runtime
(any other connection is refused `effect-denied`), before `elisp-package` loads it. The
answer is `(NAME ((FILE SHA256) ...))` once the owner has approved its content: the
package name it loads as, and each file with the digest the runtime checks it against as it
reads it; or `not-approved` (he said no, or left the question). It is sent once he has
said, so it may come after the replies to later requests; while the init files load, the
host ends the handshake so that he can be asked:

```
(query (id 64) (buffer 0) (get library-approval "/Users/me/.edom/elisp/s.el"))
  ; -> (ok ("/Users/me/.edom/elisp/s.el" (("/Users/me/.edom/elisp/s.el" "1a2b..."))))
```

`package-set` takes `PACKAGE KEY VALUE [PLACE]` (decision 0053, no version change: these are
a native command's arguments). The package `""` is the core: `KEY` is one of its settings
(`font`, `fill-column`, `candidate-rows`), which the control Lisp's `setopt` sets, checked
against its type as a package's setting is. `PLACE`, `"FILE:LINE"` or `""`, says where in
the Lisp the value was set; the core records it, with whether an init file set it while it
loaded (a `run-command` that names no invoke), so that `reload-init` can put back to their
defaults the settings the init files no longer set. A buffer's own value of a setting is set
with the native command `setq-local NAME VALUE`, in the command's buffer. Since decision 0054 (no version change) `setopt` is the control Lisp's only setter: the
`set-*` functions and the Lisp `package-set` are gone, and the native `package-set` stays as
what `setopt` runs. A native package reads its settings from the core's registry, so what is
set here is what it uses.

Searches, lines and overlays (version 17, decision 0139), what the control Lisp's library
asks of a buffer's text. Offsets are from 0, as everywhere here:

```
(query (id 64) (buffer 1) (get search "tw\\(o\\)" 0 () #f))   ; -> (ok (4 7 6 7)), or (ok ())
(query (id 65) (buffer 1) (get search "two" 17 3 #t))          ; backward, down to 3
(query (id 66) (buffer 1) (get looking-at "on" 0))              ; -> (ok (0 2)), or (ok ())
(query (id 67) (buffer 1) (get looking-back "e" 3 0))           ; a match ending at 3
(query (id 68) (buffer 1) (get forward-line 4 -1))              ; -> (ok (0 0)): POSITION SHORTAGE
(query (id 69) (buffer 1) (get line-end 4))                     ; -> (ok 6)
(query (id 70) (buffer 1) (get line-number 4))                  ; -> (ok 2)
(query (id 71) (buffer 1) (get count-lines 0 8))                ; -> (ok 3)
(query (id 72) (buffer 1) (get overlay 3))                      ; -> (ok (4 9)), or (ok ())
```

- `(get search REGEXP FROM BOUND BACKWARD)` searches for an Emacs regular expression (the
  syntax of the Emacs Lisp Reference Manual; backreferences are refused) in the buffer's
  text, with `^` and `$` at lines and case folded as the buffer's setting
  `case-fold-search` says. Forward, from `FROM` to `BOUND` (`()`: the end); backward, the
  match that starts latest at `BOUND` (`()`: 0) or after and ends at `FROM` or before. The
  answer is the match and its groups, `(START END G1-START G1-END ...)`, a group that did
  not match `() ()`; `()` when nothing matches. The text is searched where it is: nothing
  of it is sent.
- `(get looking-at REGEXP POS)`: the groups of a match that starts at `POS`, or `()`.
  `(get looking-back REGEXP POS LIMIT)`: of a match that ends at `POS` and starts at
  `LIMIT` or after.
- `(get forward-line POS N)` is Emacs's `forward-line` from `POS`: `(POSITION SHORTAGE)`,
  where it ends and the lines it could not move (a last line without a newline counts as
  a line moved, as in Emacs). `(get line-end POS)` is the end of `POS`'s line, before its
  newline; `(get line-number POS)` its number from 1; `(get count-lines START END)` is
  Emacs's `count-lines`.
- `(get overlay ID)` is where the runtime's overlay `ID` is now, `(START END)`, or `()` once
  it is deleted. The runtime makes, moves and deletes its overlays with the native commands
  `overlay-make ID START END`, `overlay-face ID FACE`, `overlay-after-string ID STRING` and
  `overlay-delete ID`, run with `run-command` in the overlay's buffer; an overlay is a range
  of the buffer (it moves with the edits, is not in the undo log, and goes at `reload-init`).

Errors: `unknown-buffer`, `out-of-range`, `bad-input` (a regexp that is not one).

A timer of the runtime's (version 17, decision 0139) is a handler subscribed to the event
`timer-event-handler` and started with the native command `timer-start HANDLER SECONDS
REPEAT IDLE` (SECONDS and REPEAT integers or numbers as strings, REPEAT `()` for once, IDLE
whether it waits for edom to have been idle that long): when it is due the core sends that
one handler a `hook` of `timer-event-handler`, run as an invoke as any hook's run (section
6). `timer-cancel HANDLER` stops it; `reload-init` and the handler's `unsubscribe` drop it.

The elements of a subtree with a role or a local name:

```
(query (id 55) (buffer 1) (get elements () (role "heading") ("id") 100 ()))
   ; -> (ok (((12 "h1" "heading" 0 (("id" "top"))) (31 "h2" "heading" 24 ())) ()))
(query (id 56) (buffer 1) (get elements 9 (tag "a" "button") () 2 31))
   ; -> (ok (((40 "a" "link" 57 ()) (44 "button" "button" () ())) 44))
```

`(get elements ROOT MATCH ATTRS LIMIT AFTER)` lists the elements strictly below node `ROOT`
that `MATCH` selects, in document order (parents before children, siblings in order). `ROOT`
`()` is the `document` element of `buffer`.

- `MATCH` is `(role "name" ...)`: elements whose role is one of the names (`"link"`,
  `"heading"`, `"button"`, `"textbox"`, `"img"`, `"list"`, `"listitem"`, `"document"`; the
  role is the one `node` reports); or `(tag "name" ...)`: elements whose local name is one of
  the names. A role name the core does not know is `bad-message`.
- `ATTRS` is a list of attribute names. Each element is reported with those of them it has.
- `LIMIT` is how many elements the caller wants at most. The core returns at most 1000 for
  one query whatever is asked for; 0 is taken as 1.
- `AFTER` is `()`, or a cursor: the node the walk goes on after.

The answer is `(ITEMS NEXT)`. An item is `(ID "tag" ROLE START ATTRS)`: the node id, the
local name, the role or `()`, where the element's text starts in the text of `buffer` (an
offset, or `()` when the element has no text there: it is hidden, empty, or not in that
buffer's document), and `("name" "value")` pairs. `NEXT` is `()` when the subtree is
exhausted. Otherwise it is a node id to send as `AFTER` in a further query with the same
`ROOT` and `MATCH`, which goes on where this one stopped. One query stops at `LIMIT` items,
and also after it has visited 50,000 nodes, so that a page of any size cannot hold the
core's thread or produce an unbounded reply: `ITEMS` may then be short, or empty, with a
`NEXT`. A cursor that is not at or below `ROOT` is `out-of-range`; one that names no node
(the page changed in between) is `unknown-node`, and the caller starts over.

Errors: `unknown-buffer`, `out-of-range`, `bad-message`, `unknown-node`.

### run-command

```
(run-command (id 50) (invoke 7) (buffer 1) (command "web-click") (args (14)) (prefix-arg ()))
   ; -> (ok (6 #f))
(run-command (id 51) (invoke 7) (command "next-line") (prefix-arg -3))
(run-command (id 57) (invoke ()) (command "set-font") (args ("JuliaMono" 14))
             (package "/Users/me/dotfiles/edom/init.rkt"))
```

**Outside an invoke** (version 6): `invoke` `()` runs a native command for an init file
while the runtime loads it, before `ready` (`package-set` for `setopt`, `load-theme`):
in the current buffer, held to no effect class, as an init file's batches are. `package`
names the package asking; the core refuses (`effect-denied`) one that is not an init file
(a guarded `--package` is not), refuses after `ready` and for a Lisp command
(`not-running`). A `load-theme` run so wins over the theme the session kept. After `ready`
the core also takes one while a `load-package` it sent is unanswered: the runtime runs the
init files' use-package `#:config` code for that package then, before `package-loaded`
(decision 0082). The runtime's side is unchanged, so this needed no new version.

Run a command by name, for the command that is running as invoke `invoke` (or, version 16,
the run of a hook's functions that is). Any command the core knows can be named: a native
one, or one a Lisp front end defined. `args` is a list of values the command receives as its
arguments (default `()`), `prefix-arg` an integer or `()` (default `()`). The reply comes
when the command has run.

- **Buffer.** The command runs in `buffer`; `()` or absent means the buffer of `invoke`.
  If it is not the buffer keys act on, the core makes it the current buffer for the command,
  as Emacs's `with-current-buffer` does, and afterwards makes the buffer keys acted on
  current again, unless the command went to another buffer itself (`switch-to-buffer`);
  nothing is shown (decision 0122, version 16; before, such a request was refused). While a
  prompt is open the minibuffer stays current: a request for another buffer is refused
  with `not-current` and nothing runs.
- **Effect classes.** The command may be run only if its effect class is no stronger than
  the class the command of `invoke` declared (section 8). Otherwise the request is refused
  with `effect-denied` and nothing runs.
- **Undo.** Everything the command changes joins the undo step of the invoke a key started:
  the same step as that command's own batches, also when commands are nested several deep.
- **A native command** runs on the core's thread, like a command a key runs, before the
  core reads the next message. The reply follows at once.
- **A Lisp command** is sent to the runtime as an `invoke` that names this request
  (section 6), and the reply is sent when that invoke answers `done`: `ok` for `(ok)`, the
  error for an error. The core does not wait: it goes on serving requests and keys. A Lisp
  command may run a Lisp command that runs another, 8 deep; a `run-command` that would go
  deeper is refused with `too-deep`. The batches of a nested command carry its own invoke
  id; the core files them under the undo step of the outermost.
- **Prompts.** A command that reads its argument in the minibuffer when it is given none
  opens its prompt and returns. The reply comes at once and says that a prompt is open. The
  prompt is then the user's to answer or abort, as if a key had opened it, and what it was
  for runs when it is accepted, as a command of its own with its own undo step. While the
  prompt is open the minibuffer is the current buffer, so a further `run-command` for the
  invoke's buffer is refused with `not-current`. Accepting a prompt (`exit-minibuffer`) runs
  whatever the prompt was opened for, so for this rule it counts as `external` whatever it
  declares.
- **When the invoke is over.** A request that names an invoke that has answered `done`, or
  an id the core never sent, is refused with `not-running`. If an invoke ends while a Lisp
  command it asked for has not answered, the core forgets that command's invoke (a later
  `done` for it is ignored) and answers the request with `cancelled`.

Reply: `(ok (REV PROMPT VALUE))`. `REV` is the revision of `buffer` after the command, or
`()` if the command removed the buffer; the runtime names it as the base of its next batch.
`PROMPT` is whether a prompt is open. `VALUE` (version 26, decision 0184) is the command's
value: what a native command's handler returned, or the `done` of a Lisp command; nil for
one that returns none. An older runtime gets `(ok (REV PROMPT))`.

The runtime sends its queued edits before a `run-command` and waits for their reply, so the
command sees them and does not run if they were refused.

Version 13 (decision 0060): `(original #t)` runs the command as it is defined, without its
advice: what the innermost advice of an advised native command asks for. Absent or `#f`, an
advised command runs with its advice (for a native one, as a new invoke with `advice`).

What needs no request of its own because `run-command` covers it: showing a buffer in the
selected window is the command `switch-to-buffer` with one argument, a buffer id or a name;
removing a buffer is `kill-buffer` with a name (a buffer with unsaved changes to a file asks
first) or, for a command declared `external`, `kill-buffer-discard-changes` with a buffer id;
`next-buffer`, `previous-buffer`, `browse-url`, `web-click`, `web-focus` and `web-set-value`
are commands like any other.

Errors: `unknown-command`, `effect-denied`, `not-running`, `not-current` (a prompt is open),
`unknown-buffer`, `too-deep`, `cancelled`, `bad-message`, and whatever the command fails
with.

### define-function

```
(define-function (id 48) (name "toy-greet") (effect reversible) (doc "Greet NAME.")
                 (source "/home/me/toy.rkt" 4) (package "/home/me/toy.rkt"))
   ; -> (ok #t)
```

Version 26 (decision 0184): define a function of the export registry whose home is this
runtime, owned by `package` (the loader's name, as for `define-command`). Its calls come
as `invoke`s with `function`. A name another owner's function holds is refused (`package`,
`NAME is already OWNER's`), unless `package` is one of the owner's init files, whose
definition replaces any. Errors: `package`, `bad-input` (a name as `define-command` refuses
one).

### call

```
(call (id 49) (invoke 9) (function "toy-greet") (args ("Ada" 2)))   ; -> (ok "hi Ada")
(call (id 50) (invoke ()) (function "tally-count") (args ()) (package "/home/me/.edom/init.rkt"))
```

Version 26 (decision 0184): call function `function` of the export registry with `args`
for invoke `invoke` (`()` outside one), as `package`'s code. The core decides the call for
the request's principal and chain: a guarded principal calls only its own functions and
those a `function` grant names (`not-granted` otherwise); a function for the owner's
callers only is refused to it (`effect-denied`), and so is one stronger than the class of
the invoke's command. A function the core answers (a native package's) runs at once, in
the invoke's undo step, and the reply carries its value. A Lisp function runs where it was
defined: in this runtime as an `invoke` with `function` and `request`, or in another
runtime, forwarded as a `run-command` is; the reply comes when that is `done`, at most 8
deep. Outside an invoke only a function the core answers may be called (`not-running`).
Errors: `unknown-function`, `not-granted`, `effect-denied`, `not-running`, `too-deep`,
`cancelled`, and whatever the function fails with.

### define-hook

```
(define-hook (id 54) (name "toy-done-functions") (doc "Run when toy is done, with what it did.")
             (args ("what")) (package "/home/me/toy.rkt"))
(define-hook (id 55) (name "owner-secret-functions") (doc "Only for the owner.") (args ())
             (owner-only #t))
   ; -> (ok #t)
```

Version 28 (decision 0186): define a hook of the registry owned by `package` (the loader's
name, as for `define-function`): describe-variable lists it, any runtime subscribes to it
(`subscribe`), and `hook` messages of it carry `args`' values in that order. With
`owner-only` no guarded package's handler is subscribed to it. A name of the core's own
hooks, or one another owner's hook has, is refused (`package`); at most 16 arguments.

### run-hook

```
(run-hook (id 56) (invoke 9) (name "toy-done-functions") (args ("ping")) (package "/home/me/toy.rkt"))
   ; -> (ok #t)
```

Version 28 (decision 0186): run hook `name` with `args` (Emacs's `run-hook-with-args`), for
invoke `invoke` (`()` outside one), as `package`'s code. The core decides it for the
request's principal and chain: only the hook's own package and the owner's code run a hook
(`not-allowed` otherwise; no grant allows it). It queues the hook's handlers in every
runtime, as for any event; their `hook` messages are sent once the request's command or
batch is done, and the reply does not wait for them. A run caused by a hook's own run is one
deeper (at most 8). Errors: `unknown-event`, `not-allowed`, `bad-input` (more than 16
values), `not-running`.

### provide-service

```
(provide-service (id 57) (service "annotate") (function "toy-annotate") (package "/home/me/toy.rkt"))
   ; -> (ok #t)
```

Version 28 (decision 0186): answer service `service` with function `function` of the
registry, which `package` defined in this runtime. Only `annotate` is answered so: the core
calls the function (an `invoke` with `function`, as any call) with the prompt's category and
the candidate, draws the prompt without the answer meanwhile, and keeps a string answer for
the open prompt. A service the core asks while drawing or dispatching a key is refused
`not-sync` (answer it with `service-set`). A guarded package needs a `service` grant naming
the service (`not-granted`). Errors: `bad-input` (no such service), `not-sync`,
`not-granted`, `unknown-function` (not the package's function).

### service-set

```
(service-set (id 58) (invoke ()) (service "mode-name") (buffer 3) (value "Toy"))
(service-set (id 59) (invoke 9) (service "url-keywords") (buffer ())
             (value (("ow" "https://owl.example/?q=%s"))) (package "/home/me/toy.rkt"))
   ; -> (ok #t)
```

Version 28 (decision 0186): set `package`'s pushed answer of service `service` for buffer
`buffer` (`()` for a service of no buffer) to `value`; `()` takes it back. The core reads
pushed answers at once, after native providers': `mode-name` (a string of 1 to 40
characters on one line), `buffer-icon` (`file`, `terminal`, `folder`, `web` or `branch`),
`keep-in-session` (a boolean) and `default-directory` (an absolute path) for a buffer;
`url-keywords` (`(KEYWORD URL)` pairs), `url-candidates` (`(NAME URL [TITLE])`) and
`hold-quit` (a boolean) for none. A guarded package needs a `service` grant naming the
service. A buffer's answers go with it; a disabled package's do not count. Errors:
`bad-input` (a value of the wrong kind, too long, or too many), `unknown-buffer`,
`not-granted`, `not-running`.

### create-buffer

```
(create-buffer (id 52) (invoke 7) (name "*outline*") (text "Guide\n") (show #t))
   ; -> (ok (23 "*outline*<2>"))
```

Make a buffer in the current workspace that visits no file. `name` must not be empty. If a
buffer has that name the new one is called `name<2>`, or `name<3>`, and so on: the first
that is free. `text` (default `""`) is what the buffer holds; point is at its start. With
`(show #t)` (default `#f`) the buffer is shown in the selected window and becomes the
current buffer; that fails with `minibuffer-active` while a prompt is open, and then no
buffer is made.

`invoke` is the invoke the request belongs to, or `()`. Making a buffer changes editor state
that is not in the undo log, which is effect class `local`: a command declared `pure` is
refused with `effect-denied`. Without an invoke (an init file) there is no class to hold the
request to. Like every buffer creation in the core this is not a transaction: undo does not
remove the buffer, `kill-buffer` does.

Reply: `(ok (ID "name"))` with the buffer's id and the name it got.

Errors: `effect-denied`, `not-running`, `minibuffer-active`, `bad-message`.

### file

```
(file (id 70) (op "read") (path "/Users/me/notes/a.txt") (package "notes"))   ; -> (ok "caf\u00c3\u00a9")
(file (id 71) (op "write") (path "/Users/me/notes/b.txt") (data "hi") (invoke 9)) ; -> (ok #t)
(file (id 72) (op "list") (path "/Users/me/notes"))                            ; -> (ok ("a.txt" "b.txt"))
```

Version 20 (SEC-0150, spec/security/broker.md R66). The sandboxed runtime sends it when the
OS refused a guarded package a file (EPERM): `op` is `read` (the reply is the file's bytes
as a string of Latin-1 characters, at most 8 MiB), `write` or `append` (`data` the bytes as
Latin-1 characters; the file is replaced atomically; the reply `#t`), `list` (the names in
the directory, at most 100,000) or `delete` (`#t`). `path` is absolute. The principal is the
invoke's, else `package`'s, as for `process-send`; the owner's code is refused
(`effect-denied`: it makes its own file accesses). The core serves it only when `path`,
links followed (for a file to be made, its directory's), is at or below a directory
granted to the principal (`file` grants, SEC-0070); otherwise `not-granted` "P may not use
DIR (the owner was asked)", and the owner is asked about the directory, as `access-refused`
asks. A failure of the file system is `file-error` with its message.

### net

```
(net (id 80) (url "https://example.com/a") (invoke 9))   ; -> (ok ("https://example.com/a" "text/plain" "cafÃ©"))
```

Version 24 (SEC-0170, spec/security/broker.md R79). A page of the web fetched by the core
with `GET` for the principal of the request (the connection's, R69 and R73, held to its
chain), control Lisp's `fetch-url`: the sandboxed runtimes have no network of their own.
`url` is `http:` or `https:` with a host (else `bad-message`). The core fetches it only
when every principal of the chain other than the owner holds a `net` grant naming the
host, or `host:port` for a port the scheme does not imply, or the network whole (remote
control's `network`); a package that shares a sandboxed runtime holds none. Otherwise
`not-granted` "P may not reach HOST (the owner was asked)", and the owner is asked about
that host. Every redirect is checked against the hosts they all hold. The reply is
`(URL CONTENT-TYPE BODY)`: the URL after redirects, the `Content-Type` or `#f`, and the
body's bytes (at most 4 MiB) as Latin-1 characters. The fetch is made off the editor's
thread, at most 8 at once for a runtime (then `net-error`); a network failure is
`net-error` with its message.

### process-start, process-send, process-close, process-kill

```
(process-start (id 60) (invoke 7) (program "cat") (args ("-u")) (dir "/tmp") (env (("K" "v"))))
   ; -> (ok 3)
(process-send (id 61) (process 3) (data "hello\n"))   ; -> (ok #t)
(process-close (id 62) (process 3))                     ; -> (ok #t)
(process-kill (id 63) (process 3))                      ; -> (ok #t)
```

Version 4. `process-start` runs `program` (a name looked up on the `PATH` it runs with, or a path)
with `args` (strings, default `()`), in the working directory `dir` (default `()`: the
editor's), with `env` (`("NAME" "value")` pairs, default `()`) set on top of the editor's
environment, its standard input, output and error each a pipe. The reply is the process id.
Running a program is effect class `external`: if `invoke` names a running invoke whose command
declared less, the request is refused with `effect-denied`; an invoke that is not running is
`not-running`; `invoke` `()` (an init file, a process callback) is not held to a class. Every
start also goes through the core's capability check, which may refuse with `process-denied`:
a Lisp package runs only programs the owner granted it (SEC-0069). The principal is the
package that defined the invoke's command, or, without an invoke, the optional field
`(package "NAME")` (version 5), which the runtime sends with the package being loaded or
called back; a refusal names it and the core asks the owner, between commands, whether to
allow the program once or always. The request is refused at once either way; the package
tries again. A principal that is not the owner's may name in `env` only `LANG`, `LC_*`,
`TERM`, `TZ`, `COLUMNS`, `LINES` and `NO_COLOR`; any other name is `process-denied`, and
nothing is asked (SEC-0110). A
program that is not found is `no-program`; any other failure to start is `process-failed`.

`process-send` writes `data` (UTF-8) to the process's standard input. It returns at once; the
core writes in order on a thread of its own. `process-close` closes the standard input once what
was sent before is written. `process-kill` stops the process; `process-exit` with `()` follows.
These name a process this connection started that has not been reported ended; otherwise
`unknown-process`. Each may carry `(invoke ID)` and `(package NAME)`, who asks, as
`process-start` does: a request made for a principal other than the owner (a guarded
package, remote control's `eval`) reaches only a process started for that principal, and
any other is `unknown-process` too (spec/platform/processes.md#R76). The runtime sends them
whenever code of a package asks. Writing after the input was closed, or once a write has failed because the
process stopped reading, is `process-failed`; the send whose write failed was already answered
`(ok #t)` and is dropped, with what was sent after it before the failure.

When the connection ends, the core kills the processes it started for it.

Errors: `effect-denied`, `not-running`, `process-denied`, `no-program`, `process-failed`,
`unknown-process`, `bad-message`.

### advice-state

```
(advice-state (inactive 7 9))
```

A notification (version 13, decision 0060); no reply. The runtime's advice (`advise`'s
handler ids) that does not run now, because the file that added it is a disabled package's.
Sent when that set changes, and once after the first advice. The runtime skips it where it
runs advice itself, on its own functions and on its direct calls of the registry's functions
it defines; for what the core invokes the core already leaves it out of `invoke`'s `advice`.

### subscribe

```
(subscribe (id 47) (event "after-change"))
(subscribe (id 48) (event "after-save-hook") (handler 3) (function "note-saved")
           (package "/Users/me/.edom/init.rkt"))
```

Ask for `hook` messages for an event. Reply: `(ok #t)`. Subscribing twice changes nothing.
Without `handler`, the whole event (only `after-change`): the runtime sends this when the first
handler for the event is registered, and runs every handler of it.

Version 11 (decision 0056, Lisp's `add-hook`): `handler` is the runtime's id for one handler
(unique for the connection), `function` its name as Lisp prints it and `package` the runtime
loader's name for the file that added it. The core sends the event to that handler alone
(`hook`'s `handlers`) and lists it on describe-variable's page for the hook. `event` is any
event the core names (`after-change` is `after-change-functions`); one that only native
packages hear (`background-poll-hook`) is refused. While `package` is a disabled package's
source the handler is not sent the event; `reload-init` forgets every handler.

Version 13 (decision 0062, Emacs's `LOCAL` argument): with `(buffer N)` the handler is local
to buffer N. It is sent only events of that buffer (the buffer an event's first argument
names, or, for an event that names none, the buffer current when it fires), before the
event's global handlers, and is forgotten when the buffer is removed, after its
`kill-buffer-hook`. Errors also: `unknown-node` for a buffer that is not one.

Version 28 (decision 0186): `event` may be a hook a package defined (`define-hook`, a native
package's). The core decides the subscription for the handler's package in the request's
chain: a guarded package subscribes to its own hooks and the core's, to another principal's
only with a `hook` grant naming it, and to an owner-only one never (`not-allowed`).

Errors: `unknown-event`, `bad-message`, `not-allowed`.

### define-mode

```
(define-mode (id 12) (name "shout-mode") (doc "Shout what is typed.") (global #f)
             (lighter " Shout") (layer ()) (source "/Users/me/pkg/shout.rkt" 4)
             (package "/Users/me/pkg/shout.rkt"))
```

Version 11 (decision 0057, the control Lisp's `define-minor-mode`). The file being loaded
defines a minor mode, kept by the core: the command `name` (Emacs's argument: none toggles, a
positive number or `#t` turns it on, zero, a negative number or `#f` off), a boolean setting
`name` (a buffer's own unless `global`), the hook `name-hook` (its handlers get the buffer and
whether the mode is on) and an entry of `describe-mode`. `lighter` and `layer` are strings or
`()`; `layer` is a keymap layer on wherever the mode is. The command is the file's (`package`),
so it is set aside while the file's package is disabled; `reload-init` forgets the modes.
Reply: `(ok #t)`. Errors: `bad-input` (a name that does not end in `-mode`, or edom's mode or a
native package's).

```
(define-mode (id 13) (name "tidy-mode") (doc "Tidy.") (global #f) (lighter " Tidy")
             (layer "tidy-mode-map") (source "init.rkt" 30) (package "init.rkt") (body #t))
```

Version 16 (decisions 0123, 0124, 0125): with `(body #t)` turning the mode on or off, by its
command or by its setting, hands the command that did it on to the runtime's
`run-mode-body` with the mode's name and the buffer, as for a major mode's body (section 7,
`define-derived-mode`): the body runs as part of that command, with the buffer current,
before the mode's hooks are sent, and its command is `reversible`. Then `NAME-hook` runs,
then `NAME-on-hook` or `NAME-off-hook`. `(init-value #t)` makes a global mode on once it is
defined, its body not run; a buffer's mode with it is refused (`bad-input`). `layer` `L`
brings `L/normal`, `L/visual`, `L/insert`, `L/operator` and `L/emacs`, each on with the mode
only in that input state: `L` and `L/emacs` above the buffers' and major modes' layers, the
evil states' above the major modes' layers for those states (Emacs's `minor-mode-map-alist`
above the local map); and `NAME-map` is another name of `L` wherever a layer is named.

### define-derived-mode

```
(define-derived-mode (id 6) (name "toy-mode") (parent "text-mode") (doc "Toys.")
                     (mode-name "Toy") (layer ()) (source "toy.rkt" 2) (package "toy.rkt"))
```

Version 13 (decision 0061, the control Lisp's `define-derived-mode`). The file being loaded
defines a major mode deriving from `parent` (a major mode, edom's, a package's or one defined
before; `()` for none): the core makes the command `name`, which turns the current buffer to
the mode, and the hook `name-hook`. `mode-name` is what the mode line says (empty: `name`
made readable); `layer` a keymap layer on in the buffers of the mode and of the modes derived
from it, or `()`. Turning a buffer to the mode runs each parent's hook, the farthest first,
then `name-hook`, then `after-change-major-mode-hook`, each with the buffer. The command is
the file's; `reload-init` forgets the modes. Reply: `(ok #t)`. Errors: `bad-input` (a name
not ending in `-mode`, a parent that is not a major mode, a cycle, a command's name, or
edom's or a native package's mode).

`layer` `()` is a mode without a keymap; the control Lisp gives every mode one, `NAME-map`.
`NAME-map` is another name of `layer` wherever a layer is named (version 16, decision 0125).

Version 14 (decision 0078): `(body #t)` says the mode has a body. Turning a buffer to such a
mode (or to one derived from it) hands the command that did on to the runtime's Lisp command
`run-mode-body`, with the mode's name and the buffer's id as its arguments, as that command's
own invocation: so the bodies run inside the command, before the hooks are sent, and may run
commands (`setq-local`). A buffer turned to the mode outside a command (a file visited from
outside) has `run-mode-body` run by the front end as a command of its own. The mode's command
is then `reversible`, since its body may edit.

### advise

```
(advise (id 3) (name "forward-char") (kind command) (how around) (handler 7)
        (function "twice") (package "init.rkt"))
```

Version 13 (decision 0060, Emacs's `advice-add`). `kind` is `command` (a command, native or
Lisp, which need not exist yet) or `function` (a function of the runtime's own, which the
runtime advises itself; the core only records it). `how` is `around`, `before`, `after` or
`override`; `handler` the runtime's id for the advice function, `function` its name and
`package` the file that added it, its principal. For a command the core then names the
handler in `invoke`'s `advice`. Describe-command lists the advice. Adding a handler again
replaces it. Reply: `(ok #t)`. Errors: `bad-input` (`keyboard-quit` and `reload-init` cannot
be advised), `bad-message` (another `how`).

Version 14 (decision 0077): `how` may also be `before-while`, `before-until`, `after-while`,
`after-until`, `filter-args` and `filter-return`, which the runtime combines as Emacs's
nadvice does; and `(depth D)`, D from -100 to 100 (absent: 0), orders the advice an invoke
names: the lowest depth outermost, and of one depth the newest.

Version 27 (decision 0185): the core keeps every language's advice, native advice
included, and decides each piece. `name` may be any command or function of the export
registry (`kind command`). `(label "L")` is Emacs's `name` property: the same package's
advice of that label on the same name is replaced. `(source "FILE:LINE")` is where it was
added; describe-function shows each piece's adder and source. More errors: `not-allowed`
(a guarded package's advice on another principal's command or function without an
`advise` grant naming it, or on what only the owner's code runs: an evaluating command, a
function for the owner's callers alone), `not-sync` (a function answered at once, which
the editor's thread runs without waiting for a runtime: advise the command that calls it),
`effect-denied` (what it advises runs in another Lisp runtime, where this advice would not
run; a native command runs in the owner's). The runtime drops advice the core refused. A
version 26 or older runtime sends neither field and is served as before, with the same
checks.

### read-from-minibuffer

```
(read-from-minibuffer (id 40) (invoke 7) (prompt "Name: ") (initial "Ada")
                      (candidates ("alpha" ("beta" "the second"))) (require-match #f)
                      (history "names") (category "command") (kind y-or-n))
   ; -> (ok "Ada Lovelace"), when the owner answers
   ; -> (error "quit" "Quit"), when the owner leaves the prompt
```

Version 14 (decision 0075: Emacs's `read-from-minibuffer`, `completing-read`, `y-or-n-p`).
Open a prompt for invoke `invoke`, which waits for the answer. `candidates` are strings or
`(TEXT ANNOTATION)` lists (`()` for none: any text); `require-match` takes only a candidate;
`history` names the history list `M-p` and `M-n` walk and the answer joins; `category`
(`command`, `variable`, `package`, `theme`, `workspace`, `buffer`, `bookmark`, `project`;
the core's own prompts have further categories a request may not name) tells annotators
what the candidates are, a candidate's own `ANNOTATION` being shown when no annotator
answers for it; `kind` `y-or-n` makes `y` and `n` answer at once.
The last three are optional.

The reply comes when the owner answers, with the text, or when the prompt is left without an
answer (`C-g`, `ESC`, anything that closes it), with the error kind `quit`. Meanwhile the core
handles keys and every other message as ever (invariant 5). If the invoke ends first (it was
cancelled, the runtime died), the prompt is closed and no reply is sent. A prompt is `local`:
a `pure` command's is refused with `effect-denied`. One prompt is open at a time: while one is
open (the Lisp's or any other) the request is refused with `minibuffer-active`. Errors:
`not-running`, `effect-denied`, `minibuffer-active`, `bad-input` (a `kind` or `category` not
listed).

Version 15 (decisions 0094, 0095):

- `invoke` may be `()`: code that runs outside any command asks, a hook function, a process
  callback, a package's `#:config`, an init file while it loads. Such a prompt is held to no
  effect class, as `process-start` without an invoke is not; `(package "NAME")` says whose
  code asks. The reply comes as for a command's. An init file that asks before `ready` ends
  the handshake (section 5).
- `kind` may also be `secret` (Emacs's `read-passwd`): the input is drawn as bullets, kept in
  no history whatever `history` says, only a key the owner pressed accepts it, and when the
  prompt closes the transaction log's record of the typing is blanked. Remote control's
  prompt events never carry its input.
- `kind` `file`, `file-for-writing` (version 25) or `directory` (Emacs's `read-file-name`,
  `read-directory-name`): the input
  completes as a path, starting as `dir` (absolute, or `~/...`; without it the default
  directory of the buffer keys act on) followed by `initial`; `candidates` are not used. The
  reply is the absolute path the answer names, relative to `dir`, or `default` (relative to
  `dir` too) when the input is left as it started. With `require-match` a name that is not
  there (for `directory`, not a directory) is not taken: the echo area says `[No match]` and
  the prompt opens again with what was typed. A `file` or `file-for-writing` prompt a
  guarded package's request opened, accepted by the owner's key read at least the question
  delay after it opened, grants the package the file of the reply for the session, to read
  (`file`) or to read and write (`file-for-writing`): spec/security/grants-trust.md#R58.
- `kind` `char` (Emacs's `read-char`): the first character typed answers, as a string of one
  character; `RET` answers `""` (which the control Lisp's `read-char` gives as `#\return`).

The runtime sends the command's queued edits before the request, so the owner sees them,
and asks again for what it knew of the buffer after the answer, since others may have edited
it meanwhile. While its command waits the runtime runs other invokes, hooks and callbacks
(each command a key started runs on a thread of its own, which parks): the invoke loop
still runs one thing at a time.

### unadvise

```
(unadvise (id 5) (handler 7))
```

Version 13 (`advice-remove`): take advice back. Reply: `(ok #t)`, or `(ok #f)` when there was
none with that handler.

### unsubscribe

```
(unsubscribe (id 49) (handler 3))
```

Version 11 (Lisp's `remove-hook`): stop sending events to `handler`. Reply: `(ok #t)`, or
`(ok #f)` when it was not subscribed.

### define-command

```
(define-command (id 1) (name "upcase-word") (effect reversible)
                (doc "Convert the word at point to upper case.")
                (source "lisp/init/commands.rkt" 12))
```

Registers (or redefines) a command implemented by the Lisp side. `effect` is one of the symbols in
section 8. `source` is a file path and a 1-based line; the path is relative to the repository root
when the file is inside it. It is the command's claim. Version 5 adds the optional field
`(package "NAME")`: the package being loaded, or whose command runs, named as source files are
(the runtime's loader says it, not the command). The core takes it if it is a package the host
had the runtime load, else records `(unknown)`, makes the command's requests as that package,
and `describe-key` names it, with "claims file" when `source` is not in its directory
(SEC-0071). Reply: `(ok #t)`.

### define-package

```
(define-package (id 4) (name "string-inflection") (kind elisp) (version "1.0.16")
                (description "underscore -> UPCASE -> CamelCase conversion of names")
                (depends "dash") (source "third_party/string-inflection/string-inflection.el"))
```

Version 9 (decision 0050). The file being loaded declares itself a package of the registry:
`list-packages` and the `packages` query list it beside the native packages, and
`package-enable` and `package-disable` act on it. `kind` is `lisp` (a `#lang control` file:
its `define-package` form) or `elisp` (an Elisp library: its feature, and the description,
`Version:` and `Package-Requires:` of its header). `depends` names the packages, native or
Lisp, that must be enabled for it to be (decision 0043); it may be empty, `(depends)`.
`source` is the runtime loader's name for the file, as `define-command`'s `package` is: the
package's commands are those whose `package` is `source`. The runtime sends it before the
file's commands, and again, before the commands, when it sends its registrations again.

The core takes `source` as it takes a command's `package` (section 7): a file the host had
the runtime load, or, before `ready`, any file (an Elisp library the init files load with
`elisp-package` becomes a known package this way, so its commands are its own and its
refusals are asked about). After `ready` a file the host does not know declares nothing
(`package`).

A package the owner disabled, or one that needs a package that is not enabled, is
registered disabled: its commands, and keys bound to them, are kept aside in the core until
it is enabled. Nothing is sent to the runtime when a package is enabled or disabled.
`reload-init` forgets the declared packages with the runtime's commands; the new runtime
declares them again, and the owner's disabling holds.

Reply: `(ok #t)` if it is enabled, `(ok #f)` if it was registered disabled.

Errors: `package` (the name is a native package's, or another file declared it),
`bad-input` (a name with spaces), `bad-message` (a `kind` other than `lisp` or `elisp`).

### define-setting

```
(define-setting (id 7) (name "toy-width") (type int) (default 80) (doc "How wide.")
                (local #f) (source "/Users/me/pkg/toy.rkt" 4) (package "/Users/me/pkg/toy.rkt"))
(define-setting (id 8) (name "string-inflection-skip-backward-when-done")
                (type bool) (default #f) (doc "...") (local #f)
                (source "third_party/string-inflection/string-inflection.el" 61)
                (package "third_party/string-inflection/string-inflection.el"))
```

Version 10 (decision 0055). The file being loaded defines a typed setting of the core's
registry: the control Lisp's `define-setting`, or a `defcustom` of an Elisp library loaded as a
package. `type` is a datum: `bool`, `int`, `number`, `string`, `path`, `size`, `value` (any
value), `(choice "a" "b" ...)`, `(list-of TYPE)`, `(or TYPE ...)`, `(cons A B)` (a list: A's
first item, B's rest). A type that is or contains `program` is refused (`bad-input`): only a
native package's setting names programs edom runs (decision 0101). `default` is checked against
it (`()` is unset). With `local` #t a buffer may have its own value (`setq-local`). `source` is
where the definition is; `package` is the loader's name for the file, as `define-command`'s.

- A setting defined by a package's file (the `source` of a `define-package`, which comes
  first) is that package's (decision 0133): its name is `PACKAGE-NAME`, or for an Elisp
  option the option's own. A name that starts with another package's name and a dash, or is
  a native package's setting, is refused. Any other name is an init file's own: it may not
  be one of the core's settings or another file's.
- `setopt` sets it as any setting (checked, its place recorded); describe-variable and
  `list-settings` show it. A value set for `PACKAGE-NAME` before the setting was defined (the
  owner's init sets it before the package loads) is kept and taken over if it fits the type.
- Disabling the package takes its settings away (`setting` queries fail) until it is enabled;
  their values are kept. `reload-init` forgets a setting the new runtime does not define again
  by the time it is `ready`.

Reply: `(ok VALUE)`, the setting's value now (the default, or what was set before).

Errors: `bad-input` (a name with spaces, a type that is none, a default of another type, a
plain name that is the core's), `package` (no such Lisp package, another file's package, a
native package, a name another file defined).

### access-refused

```
(access-refused (package "pkg/fetch.rkt") (kind file) (target "/Users/me/notes"))
```

A notification (version 5); no reply. The runtime's guard refused a package loaded with
`--package` access of `kind` (`net` or `file`) to `target` (a host, or the directory of the
file). The core asks the owner, owner-only, whether to grant it (once: until the runtime ends;
always: kept), and answers with `grant` (section 6). A package the host did not load is not
asked about.

Errors: `bad-message` (for example an unknown effect class).

### bind-key

```
(bind-key (id 2) (layer "global") (key "C-c u") (command "upcase-word"))
(bind-key (id 3) (layer "evil-leader") (key "SPC b y") (command "copy-whole-buffer-to-clipboard")
          (label "Copy buffer"))
```

`label` (version 6, optional) is what which-key shows for the binding instead of the
first line of the command's docstring.

`package` (optional; `unbind-key` and `label-key` take it too) names the package whose code
asks, as the runtime's loader names it (as `define-command`'s), and is left out for the
owner's code. A guarded package binds, unbinds and labels only in the layers of the modes it
defined (and their `/STATE` and `/localleader` layers), only to commands it defined, and
never `C-g`, `y`, `n`, `RET`, `ESC` or a remap of `keyboard-quit`, `exit-minibuffer` or
`minibuffer-keyboard-quit`; anything else is refused with `not-allowed` ("PACKAGE may bind
keys only in its own keymaps", `spec/input/keymaps.md` R90, R91).

The core keeps what a layer held before the runtime's first `bind-key` or `label-key` in
it; when the runtime is restarted for `reload-init` that is put back, so a key the init no
longer binds is edom's again (decision 0035).

Binds a key sequence in a keymap layer. The core predefines the layer `"global"`, one layer
`"buffer:<id>"` per buffer, which takes precedence over `"global"` in that buffer, and the
layers of evil, the minibuffer, modes and the rest (`docs/reference/keys.md`, "Layers and
precedence"; `spec/input/keymaps.md` has the full table). The key syntax is
section 10. Binding to a command that is not yet defined is allowed (it resolves at lookup time).
Reply: `(ok #t)`.

A layer may be named by another of its names (decision 0125): Emacs's name of a mode's
keymap, `dired-mode-map` for the dired package's `dired`, `global-map` for `global`, evil's
`evil-normal-state-map` for `evil-normal`, and `NAME-map` of every mode with a layer. An
alias followed by `/STATE` names the layer's for that state (`dired-mode-map/normal` is
`dired/normal`). The same holds for `unbind-key`, `label-key` and a key bound to a layer.
A refused request is said in *Messages* by the runtime, with the file and line of the form
that made it (decision 0126).

Errors: `unknown-layer`, `bad-key`, `bad-message`, `not-allowed`.


`bind-key`, `unbind-key`, `label-key` and `advise` may carry `(invoke ID)`, the invoke whose
code asks. Inside a running invoke the request is made for the invoke's principal (as a
batch's is, spec/security/principals.md#R48): an owner's command that a guarded package
runs binds and advises as that package. Without it, the `package` named decides.

### unbind-key

```
(unbind-key (id 6) (layer "evil-leader") (key "SPC q q"))
```

Version 8. Remove the binding of exactly `key` in `layer`, and its which-key name, so that
what is under it applies: a lower layer's binding, or nothing (Emacs's `(define-key map key
nil)`). Kept with the runtime's other changes to the layer, so `reload-init` puts the key
back when the init no longer unbinds it (decision 0035). Reply: `(ok #t)` if there was a
binding, `(ok #f)` if not.

Errors: `unknown-layer`, `bad-key`, `bad-message`.

### label-key

```
(label-key (id 4) (layer "evil-leader") (key "SPC b") (label "Buffer"))
(label-key (id 5) (layer "evil-leader") (key "SPC b") (label ()))
```

Version 6. Name a key sequence of a layer for which-key: a prefix (the group's heading and
its entry) or a binding (as `bind-key`'s `label`). `()` takes the name away. The sequence
need not be bound yet. Reply: `(ok #t)`.

Errors: `unknown-layer`, `bad-key`, `bad-message`.

### define-face

```
(define-face (id 8) (name "my-face") (doc "Mine.") (inherit "keyword")
             (foreground "#112233" "#aabbcc") (background "error") (italic #f) (bold #t))
(define-face (id 9) (name "plain") (doc ""))
```

Version 18 (decision 0149). Define a face, as Emacs's `defface` does: a name the `face`
text property may take (`put-text-property`, an overlay's `face`), drawn by the renderer in
colours relative to the theme. Every field after `doc` is optional, and one left out leaves
that attribute to the face `inherit` names (a face's name: `keyword`, `diff-added`, another
`define-face`'s). A colour is one string, `#rrggbb` or the name of one of the theme's colours
(`error`, `success`, `dim`, a syntax face's `keyword`), or two `#rrggbb`, for light and dark
themes. A face of the same name defined before by the runtime is replaced; the runtime's
faces go with it at `reload-init`. An optional `(package "SOURCE")`, as `define-derived-mode`'s,
names the Lisp package whose code defines it: `describe-face` says so, and the face is not in
force while that package is disabled (faces-themes R69); an older runtime leaves it out. The
core bounds the request itself: a name of at most 128 bytes, a doc of at most 4096, an
`inherit` that is a face's name, and at most 4096 Lisp faces. Reply: `(ok #t)`.

Errors: `bad-input` (a name that is not letters, digits and `-`; a colour that is neither),
`bad-message`.

### message

```
(message (text "init failed: keys.rkt:4: car: contract violation"))
```

Version 6. A notification; no reply. A line for the echo area and *Messages*: the runtime
says so when an init file fails to load, with its file and line, and `(message ...)` in the
control Lisp sends one.

```
(message (text "keys.rkt:4: bind-key \"C-c x\" in layer \"nope\" rejected: ...") (echo #f))
```

Version 16 (decision 0126): `(echo #f)` puts the line in *Messages* only. The runtime says
each registration the core refused, with the file and line of the form, and a hook
function's failure, `Error in HOOK (FUNCTION): ...`; a refusal of a guarded package's is
for *Messages* only.

### package-loaded

```
(package-loaded (name "foo") (ok))
(package-loaded (name "foo") (error "load-failed" "lib/util.rkt changed after the owner trusted it"))
```

A notification (version 12); no reply. The answer to `load-package`: the package loaded, or
failed to, with an error kind and message. What it registered while loading was sent
before it, so the core has its commands when it hears `ok`, and runs the command whose first
use loaded it.

### gc-pause

```
(gc-pause (us 850) (major #f))
```

A notification; no reply. Sent after each garbage collection in the Lisp runtime with the pause
length in microseconds. The bench records these.

## 8. Effect classes

Every command declares one:

| Class        | Meaning                                                                      |
|--------------|------------------------------------------------------------------------------|
| `pure`       | Reads state only (queries, `describe-key`).                                  |
| `local`      | Changes ephemeral editor state that is not in the undo log (point, selection). |
| `reversible` | Mutates content through transactions; undo restores it.                      |
| `external`   | Has effects outside the tree (files, network, processes).                    |

The classes are ordered, weakest first: `pure < local < reversible < external`. A command may
cause what its own class or a weaker one allows. This is enforced where one command acts
through another: `run-command` refuses a command whose class is stronger than the caller's
(a command declared `local` may run `pure` and `local` commands, not `reversible` or
`external` ones), and `create-buffer`, which is `local`, refuses a caller declared `pure`.
The order is defined in one place, `Effect::permits` in the `protocol/` crate; the runtime
does not check, the core does. A Lisp command's batches are refused when they need more
than its class. A native command's own class is checked after it runs: a text edit that a
native command declared `pure` or `local` logged itself is recorded as a violation
(`Editor::effect_violations`, which tests keep empty), not refused.

**A hook's run** (version 16, decision 0121) is held to `external`: its functions may run
any command, as a key may. They are code the owner installed (an init file) or trusted (a
package), not the command whose event they hear; what holds them is the capability system
(invariant 4): a program or a host is the package's of the function that asks, and a
guarded package's grants apply as everywhere else.

`ops` batches are held to the class of their invoke too (security plan P-18, SEC-0006): a
batch is refused as a whole, with `effect-denied`, if one of its operations needs more than
the command declared. `set-point` and `set-position` are `local`; every other text or tree
operation is `reversible`; a `set-attr` of `value` or `edom-do` on an element of a live web
page (it fills a field or clicks for the page, acting on a remote site) is `external`. A
batch outside any invoke (an init file, a hook handler) is held to nothing. The error names
the command and the operation: `peek is declared pure and may not edit, which is
reversible`.

`remove-node` of an element of a live web page is `external` too (version 5): the page
removes it from its document and undo does not put it back there (SEC-0075).

While the minibuffer holds a question only the owner may answer (an owner-only prompt:
extensions, grants, pinned certificates), every Lisp batch that would change the minibuffer
and every `run-command` in it is refused with `effect-denied`, inside a command or not
(SEC-0069).

Keyboard macros and agents are meant to run `external` commands only after you confirm. That
is not enforced yet; the class is recorded and reported by `describe-key` now.

## 9. Budgets

Each `invoke` has a deadline. The host waits for `done` until the deadline while serving the
command's `ops` and `query` requests. If the deadline passes first, the host returns control to the
input loop, marks the invocation as running in the background, and keeps serving its requests as
they arrive between frames. A late `done` completes it. Keys typed meanwhile are handled normally;
the MTS does not queue them behind the background command.

A background command's batches name the revision they were made for (`base`, section 7). If
the user has edited the buffer in the meantime, or moved point, the next batch is refused as
`stale` and the command fails with that error; what it had already applied stays and can be
undone. A background command can be stopped with `cancel` (section 6).

**Waiting for the owner** (version 14, decision 0075). Time an invoke spends waiting for the
answer to its `read-from-minibuffer` is not the command's. When the invoke the host waits for
opens a prompt, the host returns to the input loop at once (the invoke is *prompting*, not in
the background) and keeps what was left of its budget; when the owner answers, the host waits
for the invoke again for that much, within the key that answered, and only then, if it is
used up, does the invoke go to the background. `C-g` at the prompt answers it with `quit`
rather than cancelling the invoke.

`run-command` does not change this. A native command it runs executes on the core's thread
like a command from a key and is as long as that command is. A Lisp command it runs is an
`invoke` the host sends and does not wait for: the budget of the invoke a key started keeps
running, that invoke goes to the background when it is used up, whatever is nested below
it, and the host serves keys and requests meanwhile. The nested invoke carries the same
`deadline-ms`, which is advisory there too. Nothing of this is on the path of a key that
runs no Lisp command.

## 10. Key syntax

A key sequence is one or more chords separated by single spaces, in the style of Emacs `kbd`.

- A chord is zero or more modifier prefixes followed by a key name.
- Modifiers, in this canonical order: `C-` (control), `M-` (meta/option), `s-` (super/command),
  `S-` (shift).
- A key name is either a single printable character other than space (`a`, `A`, `/`, `é`), or one of
  the named keys `RET`, `TAB`, `SPC`, `ESC`, `DEL` (backspace), `<delete>`, `<left>`, `<right>`,
  `<up>`, `<down>`, `<home>`, `<end>`, `<prior>`, `<next>`, `<f1>` to `<f12>`.
- Shift is folded into the character for printable keys (`A`, not `S-a`); `S-` appears only with
  named keys (`S-<left>`) or together with other modifiers on non-letters.

Examples: `"C-c u"`, `"M-x"`, `"C-x C-s"`, `"C-/"`, `"RET"`, `"s-z"`.

## 11. Error kinds

`bad-message`, `unknown-buffer`, `unknown-command`, `unknown-layer`, `bad-key`, `out-of-range`,
`stale`, `read-only`, `unknown-node`, `not-a-container`, `not-an-element`, `cannot-remove`,
`unknown-event`, `too-large`, `effect-denied`, `not-running`, `not-current`, `too-deep`,
`minibuffer-active`, `unknown-process`, `no-program`, `process-denied`, `process-failed`, `quit`,
`unknown-function` and `not-sync` (version 26), and
for `done`: any string chosen by the Lisp side. A `run-command` is
also answered with the error kind of the command it ran, which for a native command is
whatever that command fails with (`bad-input`, `window-error`, ...). The runtime
uses `"control-error"`, `"elisp-error"`, `"lisp-error"`, `"unknown-command"`, `"cancelled"`, or
the kind of a core error that propagated. A reply that would exceed the frame limit is answered
with `too-large`.

## 12. Changelog

- **29** (2026-11-30): runtimes in other languages (decision 0193). Compatible with
  version 3 to 28 runtimes.
  - The query `api-info`: the catalogue as data, for generating a client library.
  - A package's manifest may name a program as its runtime (`#:runtime (program FILE
    ARG ...)` in `edom-package.sexp`): it is started under Seatbelt and speaks this
    protocol over its standard input (section 1).

- **28** (2026-11-29): hooks and services in every language (decision 0186). Compatible
  with version 3 to 27 runtimes.
  - `define-hook`, `run-hook`, `provide-service` and `service-set` (Lisp to core,
    requests); the query `hookp`.
  - `subscribe` of another principal's hook needs a `hook` grant, of an owner-only hook
    (`trust-declined-functions`, `tramp-cleanup-connection-hook`, one defined so) is refused
    to guarded packages (`not-allowed`).

- **27** (2026-11-29): advice at the export registry (decision 0185). Compatible with
  version 3 to 26 runtimes.
  - `advise` takes `label` (Emacs's `name` property) and `source`; it may name a function of
    the registry; errors `not-allowed`, `not-sync` and `effect-denied` for advice the core
    refuses.
  - A function's `invoke` carries `advice`.

- **26** (2026-11-29): functions and return values (decision 0184). Compatible with
  version 3 to 25 runtimes.
  - Requests `define-function` and `call`; the query `fboundp`; `invoke`'s `function`.
  - `done`'s `ok` carries the command's or function's value; `run-command`'s reply is
    `(REV PROMPT VALUE)` to a version 26 runtime.
  - Error kinds `unknown-function` and `not-sync`.

- **25** (2026-11-26): handles (SEC-0172). Compatible with version 3 to 24 runtimes.
  - `read-from-minibuffer`'s `kind` `file-for-writing`: a file prompt whose pick the
    package may write (spec/security/grants-trust.md#R58).
  - A brokered `file` request is made below the handle of the granted directory, never
    following a link (spec/security/broker.md#R80); `use-package`'s `#:grants` takes
    `("process" PROGRAM "#:args" (ARG ...))`, each ARG a string, `("any")` or `("rest")`
    (spec/security/grants-trust.md#R57).

- **24** (2026-11-26): a runtime per package with powers (SEC-0170,
  spec/security/principals.md#R73, R74, spec/security/broker.md#R79). Compatible with
  version 3 to 23 runtimes.
  - The request `(net (id ID) (url URL) [(invoke ID)] [(package NAME)])`: the brokered
    network (above).
  - A sandboxed runtime of one package with powers is started with
    `--sandboxed --id-base 2^42 + slot * 2^36`; every request on its connection is that
    package's, and one naming a package it does not hold is refused `effect-denied`.

- **23** (2026-11-25): one principal per connection (SEC-0169,
  spec/security/principals.md#R69 to R72). Compatible with version 3 to 22 runtimes.
  - The query `(library-approval PATH)`, answered when the owner has said (above).
  - The owner's runtime's requests are the owner's: one naming a package that would be a
    guarded principal is refused `effect-denied` before it is served. Remote control's
    eval runtime (`--remote-eval`, ids from 2^41) is `remote-control` for every request and
    may define only `remote-control-eval`.
  - `load-package` sent to the owner's runtime is a package the owner approved: it loads
    unguarded, as his.

- **22** (2026-11-24): the chain (SEC-0167, spec/security/principals.md#R62, R64, R66).
  Compatible with version 3 to 21 runtimes (section 5).
  - `invoke` carries `(chain NAME ...)`, the principals other than the owner it runs for,
    its own first; absent for the owner's chain.
  - The notification `(chain (id ID) (principals NAME ...))` (Lisp to core) comes just
    before the request `ID` that code made in a chain: work an invoke's code left behind (a
    hook function, a timer, a process callback, a thread, advice) keeps the chain of the
    invoke it was made in. The core holds that request to each principal named as well as
    to its own, and in the owner's runtime a request the owner's code makes in it is the
    first principal's.
  - `create-buffer` carries `(package NAME)`. With `show`, a buffer is shown only for the
    owner's code or a principal's own command; otherwise `effect-denied`.

- **20** (2026-11-22): queries name their invoke; files for the sandbox of guarded
  packages (SEC-0150). Compatible with version 3 to 19 runtimes (section 5).
  - A `query` made while an invoke's code runs carries `(invoke ID)` (section 7).
  - The request `file`: a guarded package's file access that the OS refuses the sandboxed
    runtime, made by the core under the package's `file` grants.
  - The notification `run-config (name N)` (core to Lisp): package N loaded in the
    sandbox; the owner's runtime runs the init files' `#:config` for it, then answers
    `package-loaded` for N, and the core says N loaded only then.
  - The runtime's `--sandboxed` and `--id-base N` arguments (not messages): the sandbox's
    requests, hook handlers and advice are numbered from N + 1, its invokes from N.

- **19** (2026-11-20): files that change on disk (FILES-0016). Compatible with version 3 to
  18 runtimes (section 5).
  - The transaction source `disk` in `hook`'s `txn`: a revert from the buffer's file, by
    `revert-buffer` or by auto-revert. A runtime before 19 is sent `native` for it.

- **18** (2026-11-20): faces (decision 0149). Compatible with version 3 to 17 runtimes
  (section 5).
  - `define-face` (Lisp to core, request): the control Lisp's `defface`.

- **17** (2026-11-20): the control Lisp's library (decisions 0130 to 0139). Compatible with
  version 3 to 16 runtimes (section 5).
  - The queries `search`, `looking-at`, `looking-back`, `forward-line`, `line-end`,
    `line-number`, `count-lines` and `overlay`.
  - The event `timer-event-handler`, and the native commands `timer-start`,
    `timer-cancel`, `overlay-make`, `overlay-face`, `overlay-after-string` and
    `overlay-delete` (no change to the messages).
  - Package settings are named `PACKAGE-NAME` (`helia-author`, decision 0133): `package-set`
    with the package `""` takes the whole name and the core finds the package; `setting`,
    `setting-type` and `define-setting` take and give these names.

- **16** (2026-11-19): hooks run as commands, minor modes as Emacs's (decisions 0121 to
  0126). Compatible with version 3 to 15 runtimes (section 5): only a version 16 runtime is
  sent a `hook` with `invoke`.
  - `hook` carries `invoke` and `buffer`: the run of a hook's functions is an invoke of its
    own, held to `external`, with that buffer current, answered with `done`.
  - `run-command` in a buffer keys do not act on makes it current for the command, unless
    a prompt is open (`not-current`).
  - `define-mode` takes `body` and `init-value`; a mode's layer brings its layers for the
    input states, and every layer `NAME-map` and Emacs's other names for layers.
  - `message` takes `echo`.
  - `NAME-on-hook` and `NAME-off-hook` for every minor mode.


- **1** (2026-11-13): initial version.
- **1, revision 2** (2026-11-14): clarifications from implementing both sides (the runtime and
  the host): environment and shutdown, fatal versus answerable malformed input, pipelining, what is legal
  before `ready`, invoke ordering, revision and undo semantics of point-only batches and
  properties, the per-buffer layer name, the nesting limit. No change on the wire.

- **2** (2026-11-14): the tree on the wire (decision 0010, OM-0009), and the proposals that
  were open against version 1. Not compatible with version 1: the two sides must match
  (section 5).
  - `invoke` carries `point-max`, `rev` and `focus` (the `point-max` proposal: `upcase-word`
    went from three round trips to two).
  - `cancel` (core to Lisp) and the `done` kind `cancelled`.
  - `ops`: optional `base` revision and the error `stale`; tree operations `insert-node`,
    `remove-node`, `move-node`, `set-attr` and `set-position` in the same batch and
    transaction as text operations; node operands `(new K)`; the reply is `(REV (NODE ...))`
    where it was `REV`.
  - `query`: `rev`, `text-property` (the property-query proposal), `position`, `position-at`,
    `offset-of`, `focus`, `document`, `node`, `text`, `element-by-id`.
  - `subscribe`, and `hook` is now sent: `after-change` with `kind` and `tree`; `buffer` may
    be `()`.
  - Handshake: a mismatching `hello` is answered with the core's version before the close.
  - Error kinds `stale`, `too-large` (was `out-of-range` for an oversized reply),
    `unknown-node`, `unknown-event`, `cancelled`.
  - Deferred: a query for all properties at a position or for property spans (one property
    at one position is what `get-text-property` needs; spans want a design for how the
    renderer will use them); cancelling by the runtime's own choice (a command can already
    end itself with `done`); hooks other than `after-change`; a `before-change` hook that
    could veto (needs the core to wait on Lisp inside a transaction, which invariant 5
    forbids on the input path).

- **3** (2026-11-15): Lisp runs commands, makes buffers and asks for elements by role
  (WV-0012 proposed all three; `docs/design/decisions/protocol-3.md`). Not compatible with version
  2: a version 2 core would never answer the new requests, so the two sides must match
  (section 5).
  - `run-command` (Lisp to core): run any command by name for a running invoke, held to the
    caller's effect class, in the caller's undo step. Reply `(REV PROMPT)`.
  - `invoke` may carry `request`: the invoke serves a `run-command` and the runtime runs it
    nested in the command that waits for that request. `cancel` unwinds nested commands
    from the inside out.
  - `create-buffer` (Lisp to core). Reply `(ID "name")`.
  - `query`: `buffers` and `elements` (elements of a subtree by role or local name, with a
    limit and a cursor).
  - The effect classes are ordered, and the order is enforced for `run-command` and
    `create-buffer` (section 8).
  - Error kinds `effect-denied`, `not-running`, `not-current`, `too-deep`.
  - Replies to a `run-command` of a Lisp command are the one exception to replies in
    request order (section 6, `reply`).
  - Not added, because `run-command` covers them: requests to show a buffer and to remove
    one. The native `switch-to-buffer` takes a buffer id or a name as its argument for this.
  - Deferred: holding `ops` batches to the effect class of their invoke (done since, P-18,
    section 8); running a command
    in a buffer that is not current; `run-command` outside an invoke (init files, hook
    handlers); a query for the current buffer and for the buffers of one workspace; a
    direction or a start position for `elements`.

- **4** (2026-11-15): processes (`docs/design/decisions/process.md`, PROC-0004). Compatible with
  version 3 runtimes: the core accepts `hello` with 3 or 4 and welcomes the runtime in its own
  version (section 5).
  - `process-start`, `process-send`, `process-close`, `process-kill` (Lisp to core).
  - `process-output`, `process-exit` (core to Lisp, notifications).
  - Error kinds `unknown-process`, `no-program`, `process-denied`, `process-failed`.
  - Deferred: signals other than kill, ptys, binary data, a list of running processes, ranges
    (overlays) over the wire.

- **15** (2026-11-19): prompts outside commands and more of Emacs's readers (decisions 0094,
  0095). Compatible with version 3 to 14 runtimes (section 5).
  - `read-from-minibuffer` with `invoke` `()` and a `package`: a hook function, a process
    callback or an init file asks. One before `ready` ends the handshake; `ready` comes once
    the init files have loaded.
  - `read-from-minibuffer`'s kinds `secret`, `file`, `directory` and `char`, and its fields
    `dir` and `default`.
  - The `region` query.
- **14** (2026-11-19): prompts that answer the Lisp that asks, and the rest of Emacs's advice
  (decisions 0075 to 0079). Compatible with version 3 to 13 runtimes (section 5).
  - `read-from-minibuffer` (Lisp to core, request), answered when the owner answers, or with
    the error kind `quit`; its time does not count against the invoke's budget (section 9).
  - `advise` takes `depth` and Emacs's other combinators.
  - `define-derived-mode` takes `body`: the mode's body runs as part of the command that
    turned the mode on, as the runtime's `run-mode-body`.
  - The `setting-type` query.
  - Error kind `quit`.
  - Gone: the core's `pick-and-run`, through which a prompt ran a command with its answer.
- **12** (2026-11-19): packages `use-package` fetched (decision 0065). Compatible with
  version 3 to 11 runtimes (section 5): such a runtime is never sent `load-package`, and a
  package that would need it is listed as failed to load.
  - `load-package` (core to Lisp, notification): a package to load, with every file's
    digest and its grants.
  - `package-loaded` (Lisp to core, notification): its answer.
  - `grant` is never sent with kind `code` (the owner's trust in a package's content is
    the core's to check).
- **11** (2026-11-18): hooks from Lisp by name (decision 0056). Compatible with version 3 to
  10 runtimes (section 5).
  - `subscribe` takes `handler`, `function` and `package`: one handler of any named event.
  - `unsubscribe` (Lisp to core, request).
  - `hook` carries `handlers`, and for a named event `args` in place of `txn`.
  - `define-mode` (Lisp to core, request): a minor mode (decision 0057).
- **10** (2026-11-18): settings the Lisp defines (decision 0055). Compatible with version 3
  to 9 runtimes (section 5).
  - `define-setting` (Lisp to core, request): a typed setting, plain or `PACKAGE-NAME`.
  - The `setting` query: a setting's value, in the query's buffer.
  - `setting` (core to Lisp, notification): a setting the runtime defined changed.
  - The `packages` query lists a Lisp package's settings.
- **9** (2026-11-18): Lisp packages in the registry (decision 0050). Compatible with
  version 3 to 8 runtimes (section 5).
  - `define-package` (Lisp to core, request): a file's manifest.
  - The `packages` query's `KIND` may be `"lisp"` or `"elisp"`.
- **8** (2026-11-18): `unbind-key` (Lisp to core, request), so the owner's init can take
  edom's own keys away (`unbind-key`, `leader-unbind`; the control Lisp's `keymap-unset`,
  `leader-unset` and a command of `#f` since decision 0059). Compatible with version 3 to 7
  runtimes (section 5).
- **7** (2026-11-17): packages (decision 0039). Compatible with version 3 to 6 runtimes
  (section 5).
  - The `packages` query.

- **6** (2026-11-17): the owner's configuration in Lisp (decision 0035). Compatible with
  version 3 to 5 runtimes (section 5).
  - `bind-key` takes an optional `label`; `label-key` (Lisp to core) names prefixes and
    bindings for which-key.
  - `message` (Lisp to core, notification).
  - `run-command` with `invoke` `()` and a `package`: native commands from init files
    while they load.
  - The runtime's `--owner-dir` and `--owner-file`.

- **5** (2026-11-16): principals and grants (`docs/design/decisions/security.md` SEC-0069 to
  SEC-0071). Compatible with version 3 and 4 runtimes (section 5).
  - `define-command` and `process-start` take an optional `package`.
  - `access-refused` (Lisp to core, notification) and `grant` (core to Lisp, notification).
  - `process-start` needs the package's grant; `process-denied` names the principal.
  - `remove-node` of a live page's element is `external`; Lisp may not change an owner-only
    prompt.

- **13** (2026-11-19): advice, major modes and local hooks (decisions 0060 to 0062).
  Compatible with version 3 to 12 runtimes (section 5).
  - `advise` and `unadvise` (Lisp to core): `advice-add` and `advice-remove` on a command,
    native or Lisp, or on a function of the runtime's own. `invoke` carries `advice`, the
    handlers to run around the command; `run-command` takes `original`, which runs a command
    without its advice. `advice-state` (core to Lisp) names the advice that is off while its
    package is disabled.
  - `define-derived-mode` (Lisp to core) and the `major-mode` query.
  - `subscribe` takes `buffer`: a hook local to that buffer.
  - Not added: the core running a hook's function inside a command (a major mode's body runs
    from its hook, between commands, and cannot `run-command`); advice with Emacs's other
    combinators (`:filter-args`, `:filter-return`, `:before-while`, ...); `add-hook`'s
    `DEPTH`.
