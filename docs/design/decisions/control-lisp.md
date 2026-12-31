# Decisions: the control Lisp and its runtime (D)

Same format as `../decisions.md`. All dated 2026-11-13/14.

## D-01 The Lisp writer copies the Rust writer byte for byte

- **Context:** Protocol section 3 allows either side to emit any escape in its list. Racket's
  `write` is legal on the wire, but it escapes differently from the Rust writer (`\a`, `\e`,
  `\uXXXX` for non-graphic characters).
- **Decision:** `wire.rkt` has its own writer that produces exactly what `protocol/src/sexp.rs`
  produces: `\\`, `\"`, `\n`, `\t`, `\r`, other control characters and U+007F as `\U` plus eight
  hex digits, everything else raw UTF-8. Encodings can then be compared as strings with the Rust
  tests, and there is one canonical text per message.
- **Alternatives:** `write` plus a check that the result is in the subset (correct, but two
  encodings of the same message, and `write` output depends on Unicode tables of the Racket
  version).

## D-02 Reading: `read` behind a readtable, parameters, a depth scan and a subset check

- **Context:** The payload is read with Racket's `read`, which by default accepts far more than
  the subset, including syntax that loads code (`#reader`, `#lang`).
- **Decision:** Four layers. (1) A readtable in which `'` `` ` `` `,` `;` `|` `[` `]` `{` `}` `\`
  `+` `.` `/` are errors outside strings and `#` accepts only `#t`/`#f` followed by a delimiter;
  this removes every `#` syntax at once (reader extensions, graphs, vectors, boxes, characters,
  keywords, byte strings, radix prefixes, comments). (2) All `read-accept-*` parameters off, as a
  second line of defence. (3) The result must be in the subset: integers within i64, symbols
  matching `[a-z][a-z0-9-]*`, strings, booleans, proper lists; floats and anything else are
  rejected. (4) Nesting depth is checked on the text before `read` runs, with the Rust limit
  (128). Exactly one datum per payload; UTF-8 is decoded strictly.
- **Known difference:** inside strings Racket also accepts octal, `\x`, `\'`,
  backslash-newline and surrogate-pair `\u` escapes, which the Rust reader rejects. A conforming
  peer never sends them, so the Lisp reader is slightly more liberal than required.
- **Cost:** about 10 to 25 microseconds per message, most of it `read` itself. A hand-written
  parser would be a few times faster; not needed at three round trips per command.
- **Alternatives:** a hand-written parser (exact parity with Rust, faster, but the task and
  the project brief call for Racket's native reader); `read` with parameters only (cannot turn off
  vectors, quote, `#;`, `#x10`, `#true`, `+5`).

## D-03 Three threads, one write lock

- **Decision:** A reader thread is the only reader of the socket; it completes pending requests
  and queues `invoke`/`hook` as events. The thread that calls `client-run` runs commands and hook
  handlers one at a time in arrival order. A third thread forwards GC events. Every frame is
  built in memory and written while holding one lock, which also allocates request ids, so
  frames never interleave and ids go out in increasing order.
- **Alternatives:** no reader thread, with the command thread reading until its reply arrives
  (one thread switch less per round trip, but then no other thread may issue a request and a
  socket close is noticed only at the next read).

## D-04 Edits are queued; a query flushes them in the same write

- **Context:** A command should cost few round trips, and queries must see earlier edits.
- **Decision:** The protocol-backed `buffer-backend` queues `insert`/`delete`/`set-point`.
  A query that needs the core sends the pending `ops` batch and the `query` as two frames in one
  write and then waits for both replies, so "flush, then query" is one round trip. The queue is
  also flushed at command end, before `done`. Consecutive `set-point`s are merged. A queue of
  2048 operations or 1 MiB of inserted text is flushed early to stay far below the frame limit;
  those batches carry the same invoke id and so remain one undo step.
- **Point and point-max are tracked locally.** Point is seeded from the `invoke` and moved
  through queued edits with the core's marker rules; point-max is tracked the same way once
  queried. Neither then costs a round trip. Both are forgotten when a batch is rejected.
  This is exact as long as nothing else edits the buffer during the command, which holds until
  the command overruns its deadline (protocol section 9, where conflict detection is already an
  open item).
- **Consequence:** an invalid edit raises at the next flush, not in the call that queued it, and
  the core applies none of that batch.
- **Alternatives:** one round trip per edit (simple, slow); a read cache in the backend so that
  `char-after` loops are free (attractive for elisp-lite, see D-11; not done because staleness
  rules need care).

## D-05 When a command raises, queued edits are dropped

- **Context:** The task fixes that nothing more is flushed after an exception.
- **Decision:** On any exception the queue is discarded and `done (error kind message)` is sent.
  Batches the core already applied stay applied, as protocol section 7 says.
- **Consequence to know about:** what survives a failing command depends on where its queries
  happened to fall, since a query flushes. Flushing the queue before reporting the error would
  make "every edit before the error is applied" hold regardless of batching, like Emacs.
  Worth revisiting together with a core-side rollback of failed invokes.

## D-06 Error kinds

- **Decision:** `runtime/error.rkt` defines `exn:fail:edom`, an `exn:fail` with a `kind` string.
  Error replies from the core are raised as this exception with the core's kind and message.
  For `done`: an `exn:fail:edom` reports its own kind; anything else reports `"lisp-error"`.
  Commands defined in `#lang control` report other failures as `"control-error"`. A command the
  runtime does not know is `"unknown-command"`; an `invoke` that is malformed but has a readable
  id is answered with `"bad-message"`. Client-side conditions use `"connection-closed"` and
  `"handshake"`.
- **Note for elisp-lite:** raise `exn:fail:edom` with kind `"elisp-error"` to get that kind in
  `done`.

## D-07 Registrations do not wait for their replies

- **Decision:** `define-command` and `bind-key` are sent as soon as they are registered and the
  reply is handled when it arrives. A rejection is printed on stderr and recorded
  (`client-registration-errors`). `ready` is sent without waiting for outstanding replies; frame
  order already guarantees the core sees every registration first. Loading an init file with
  many definitions therefore costs no round trips, and a core that answers registrations only
  after `ready` cannot deadlock the runtime.
- **Alternatives:** one synchronous round trip per registration, raising at the call site
  (better error locality, slower startup, and an error would abort the rest of the init file).

## D-08 Own Unix socket module

- **Context:** `racket/unix-socket` is in the distribution but reports "unix domain sockets are
  not supported on this platform" on the Racket that nixpkgs builds for macOS. That build has
  `(system-type 'os)` = `unix`, and the library then accepts only Linux and library paths ending
  in `bsd` (`aarch64-darwin` matches neither). CI runs the same build on macos-14.
- **Decision:** `runtime/unix-socket.rkt` calls `socket`/`connect`/`bind`/`listen`/`accept`
  through `ffi/unsafe`, choosing the `sockaddr_un` layout from `(system-type 'os*)`, and wraps
  the descriptor with `unsafe-file-descriptor->port`. `connect` is blocking (immediate for a
  local socket); the listener polls and exists for the tests' mock core.
- **Not tested here:** the Linux layout (no Linux machine in this workstream or in CI).
- **Alternatives:** talk over stdin/stdout instead (a protocol change; stdout is useful for
  logs); patch the library or install a fixed one (no package installs allowed).

## D-09 Exit status of the runtime

- **Decision:** 0 when the core closes the connection at a frame boundary; 1 when the handshake
  fails, the socket cannot be reached, or the connection breaks on a malformed frame or I/O
  error; 2 for bad command-line arguments. An init file that fails to load is reported on stderr
  and does not change the status.

## D-10 The control language is closed and small

*Revised by decisions 0035, 0059 and 0137: `bind-key` is unbound (keys are bound with
`keymap-set` and its kin) and `require` takes sibling files of the owner's configuration.*

- **Decision:** `#lang control` is Racket's reader with `lisp/control/main.rkt` as the module
  language. That file's `provide` is the whole language: `define-command`, `bind-key`, the buffer
  API and a fixed list of Racket bindings. There is no `require`, `provide`, `define-syntax` or
  `module`, so a control module cannot reach the rest of Racket.
  - `define-command` takes an unquoted effect class, checked at expansion time, default
    `reversible`. A string literal followed by more body forms is the docstring. The name is
    bound to a command value that is callable with no arguments, so commands can call each other.
  - `bind-key` is a function: `(bind-key key command #:layer "global")`, where `command` is a
    command value (typos are unbound-identifier errors) or a name string (for commands defined
    later or by another front end).
  - The source file comes from the module's run-time source path, not from the path compiled
    into the `.zo`, so a moved checkout still reports correct paths. It is made relative to
    `EDOM_ROOT`, or else to the directory containing the `lisp/` this language lives in. The
    line comes from the syntax object.
- **Open:** control modules cannot yet share definitions with each other (no `provide`).
- **Alternatives:** exporting all of `racket/base` (large, implicit surface that the project's
  own Lisp would then have to keep compatible with).

## D-11 Word scanning reads a window; `upcase-word` costs three round trips

- **Decision:** `word-at`, `scan-forward` and `scan-backward` fetch one window of 128 characters
  either side of the starting position and grow it (doubling) only if the scan leaves it.
  `word-at` returns start, end and text so the caller needs no second query. `upcase-word` is
  therefore: `point-max`, one `buffer-substring`, one `ops` batch (`delete`, `set-point`,
  `insert`), then `done`. Two round trips when there is no word, one in an empty buffer.
- **How to get to two:** `point-max` is needed only to clamp the window. If `invoke` carried
  `point-max` next to `point`, most commands would save a round trip (proposed to the lead).
- **Alternatives:** a transparent read cache inside the backend, which would also make
  `char-after` loops in elisp-lite cheap. Left for when elisp-lite's access patterns are known.

## D-12 GC pauses

- **Decision:** A log receiver on topic `GC` at level `debug` gets Racket CS's `gc-info` prefab
  struct for every collection. The pause is `end-time - start-time` (wall-clock milliseconds as
  floats), rounded to microseconds; `major` is true for mode `major`. The monitor starts right
  after `welcome`, so collections during init loading are reported before `ready`.
- **Alternatives:** process-time difference (excludes time the collector waits for other
  threads; wall-clock is what the user feels).

## D-13 Startup cost

- **Measured** (compiled with `raco make`, Apple Silicon, CPU time user+sys, best of 8, because
  the machine was under heavy load from other builds): bare `racket -n` 0.04 s; `racket/base`
  0.08 s; the whole runtime up to the socket connect 0.14 s. `racket/contract/base`, which
  `api.rkt` requires for `contract-out`, accounts for 0.05 s of that; the runtime's own modules
  (wire, client, socket, FFI) for about 0.01 s. Loading `lisp/init/commands.rkt` and reaching
  `ready` adds little when compiled; uncompiled init files in `#lang control` cost a second or
  more because the expander has to load.
- **Decision:** The runtime avoids contract-system dependencies of its own (a small queue
  instead of `racket/async-channel`, hand-rolled argument parsing instead of `racket/cmdline`).
- **Wall clock** (same machine, load average still about 60 on 8 cores, so read these as upper
  bounds): spawn to `ready` with `--init lisp/init/commands.rkt` 0.25 s (median of 5, range
  0.21 to 0.26). `upcase-word` from `invoke` sent to `done` received, against the Racket mock
  core over a real Unix socket, 200 runs: p50 0.6 ms, p99 1.7 ms, max 4.1 ms; this includes the
  mock's own time. Collections reported during startup: four minor ones, 0.1 to 3.2 ms.
- **`racket -y` costs about 0.17 s more** (0.42 s to `ready`; it loads the compilation manager),
  so stale `compiled/` directories are better handled by running `raco make` in the build.

## D-14 The mock core is a module, not test-local code

- **Decision:** `runtime/mock-core.rkt` implements the core's side of the protocol over any port
  pair, with a string buffer, and decodes messages on its own (it shares only `wire.rkt`'s
  framing with the client). Other workstreams can use it to test front ends through the real
  client without Rust.

## D-15 Hooks

- **Decision:** `client-add-hook-handler!` registers handlers per event name on a client.
  Handlers run on the command thread, in arrival order with invokes, never during a command.
  A failing handler is reported on stderr. Hooks without handlers and messages with unknown tags
  are ignored (logged at warning level on the `edom` logger).
- **Open:** `api.rkt` has no hook registry, so front ends cannot subscribe yet.

## D-16 `main.rkt` requires the runtime through collection paths

- **Context:** Racket names a module instance by the spelling of its path. Init files reach the
  runtime through collections (`#lang control` is looked up on `PLTCOLLECTS`). When `main.rkt`
  required `client.rkt` by relative path and was started through a differently spelled path
  than `PLTCOLLECTS` (a symbolic link, `/tmp` versus `/private/tmp`), `api.rkt` was instantiated
  twice: init files registered commands in one registry while the client forwarded and looked
  up in the other, so nothing was registered. A test reproduces this with a symbolic link.
- **Decision:** `main.rkt` requires `runtime/client` and `runtime/unix-socket` as collection
  paths and finds the default init file with `collection-file-path`. Everything else under
  `lisp/` uses relative paths, which then all resolve from the `PLTCOLLECTS` spelling.
- **Consequence:** the runtime does not start without `PLTCOLLECTS` (already required by
  protocol section 1), and it runs the `runtime` collection that `PLTCOLLECTS` names, even if
  `main.rkt` itself was started from another checkout.

## D-17 Stale `compiled/` directories

- **Context:** Plain `racket file.rkt` uses a `.zo` whenever it is newer than its own source and
  never checks dependencies. After editing `client.rkt` with an older `compiled/main_rkt.zo`
  around, the runtime fails at load with "instantiate-linklet: mismatch".
- **Decision:** Nothing in the runtime can prevent this (it happens before any of its code
  runs). The build should run `raco make lisp/runtime/main.rkt` and the init files before the
  host spawns the runtime. `raco test` has the same hazard unless run with `--make`; a tree
  with no `compiled/` directories (a fresh checkout, CI) is always safe, only slower.
- **Alternatives:** spawning with `racket -y` (always correct, about 0.17 s slower per start).

## D-18 The invoke context in `api.rkt`

- **Context:** The protocol's `invoke` carries `prefix-arg` and `args`, but `api.rkt` gave front
  ends no way to read them: a command's procedure takes no required arguments, and
  `current-invoke` lives in `client.rkt`, which front ends must not depend on (C-13,
  proposal 1). The lead authorised a compatible extension of `api.rkt`.
- **Decision:** `api.rkt` exports, next to everything it exported before:
  - `(struct invoke-context (prefix-arg args))`, with `prefix-arg` an exact integer or `#f` and
    `args` a list (the invoke's protocol values, unconverted);
  - `no-invoke-context`, which is `(invoke-context #f '())`;
  - `current-invoke-context`, a parameter holding an `invoke-context`, by default
    `no-invoke-context`;
  - `(current-prefix-arg)` and `(current-invoke-args)`, which read the parameter;
  - `(prefix-numeric-value [arg (current-prefix-arg)])`, which maps `#f` to 1.

  The client parameterizes `current-invoke-context` around each command, together with
  `current-buffer-backend`. Commands are still called with no arguments. `client.rkt` keeps its
  own `current-invoke` (the whole wire struct, deadline included) for code that already depends
  on the client.
- **Outside an invoke** (tests with a string buffer, a command called at load time) the context
  is `no-invoke-context`: no prefix argument, a count of 1, no arguments. A command called from
  another command's body sees its caller's context.
- **The prefix argument is a number or nothing.** The core resolves `C-u` alone to 4 and `-`
  alone to -1 before it sends the invoke, so Emacs's raw forms `(4)` and `-` do not exist on
  this side. elisp-lite's `current-prefix-arg` and `(interactive "P")` therefore yield an
  integer or nil. Code that only passes the raw value to `prefix-numeric-value` is unaffected;
  code that tests `(consp current-prefix-arg)` to detect a bare `C-u` is not served. Fixing that
  needs a raw form in the protocol.
- **Front ends.** The control Lisp exports `(prefix-arg)`, `(prefix-numeric-value)` and
  `(invoke-args)`. In elisp-lite a registered command binds the Elisp variable
  `current-prefix-arg` from the context for the duration of the command, but only inside an
  invoke, so Elisp code that binds the variable itself and calls a command directly still
  works. An invoke's `args`, when not empty, become the Elisp function's arguments in place of
  those its `interactive` form would compute (`#t` and `#f` become `t` and `nil`, strings are
  copied so they are mutable).
- **Counts in the default commands.** `upcase-word` with count N converts the word at point (the
  word point is in or right after, else the next one) and the N-1 words after it; point ends
  after the last word converted; it stops early at the end of the buffer; N of zero or less does
  nothing. With no count or a count of 1 it sends exactly the requests it sent before (D-11).
  Each further word costs further round trips (not measured), since the next word is looked up
  after the previous one has been replaced; all batches carry the one invoke id, so the command
  remains one undo step. `snake-case-word` takes `(interactive "p")` and does the same
  with its own notion of a word (a run of alphanumerics at or immediately before point); it
  still signals `user-error` when there is no word at point.
- **Evil counts** needed no change. Digits in normal state run `digit-argument`, so `3 C-c u`
  already reached `RemoteInvocation.prefix_arg`; a unit test in `core/src/evil/mod.rs` and an
  integration test now pin that down.
- **Alternatives:** passing the prefix argument and args as arguments to the command procedure
  (breaks every registered procedure of no arguments); a single `current-prefix-arg` parameter
  (leaves `args` unreachable and needs a second parameter the next time `invoke` grows a field);
  exposing the wire struct itself (ties front ends to `wire.rkt`).

## D-19 Emacs's conditions in the control Lisp

- **Date:** 2026-11-21
- **Context:** `condition-case` knew only `quit`, `error` and `t`, `user-error` was an
  `error` no handler could tell apart, and there was no `unwind-protect`, `ignore-errors` or
  `signal`, so Emacs code that cleans up or tells a user's mistake from a bug had to be
  rewritten.
- **Decision:** `user-error` raises a subtype of `exn:fail:user`, matched by the conditions
  `user-error` and `error`, and still `control-error` on the wire. A handler names one
  condition or a list; the names are `quit`, `error`, `user-error`, `arith-error` (Racket's
  division by zero), `wrong-type-argument` (any other contract error), `file-error` (Racket's
  file-system errors) and `t`, and a misspelt name stays a syntax error. A handler with no
  forms is nil. `ignore-errors`, `unwind-protect` (over `dynamic-wind`, so a cancellation
  runs the unwind forms too) and `signal` (for those names, with Emacs's message) are on
  the surface. `catch` and `throw` stay off it.
- **Alternatives:** any symbol as a condition (a misspelt handler would silently never
  match); Emacs's full hierarchy (`args-out-of-range`, `void-variable`, ...), which Racket's
  exceptions do not separate.
- **Tested:** `lisp/control/tests/control-test.rkt::"user-error is a condition of its own;
  handlers name lists and Emacs's conditions"`, `::"unwind-protect runs its unwind forms
  however the body ends"`.
- *Revised by D-20: a handler may name any error symbol, with Emacs's hierarchy
  (`lisp/control/condition.rkt`); `signal` signals any of them.*
## D-20 Emacs's conditions in the control Lisp; its match data per principal

- **Date:** 2026-11-21
- **Context:** `condition-case` knew only `quit`, `error` and `t`, and `user-error` raised
  what `error` raised, so a handler could not tell a mistake of the user's from a bug, nor
  catch `arith-error` or `file-error` as Emacs code does (`docs/spec/lisp/control-language.md`).
  The library's match data was one box for the runtime, so the owner's code and a
  package's read and replaced each other's (`control-library.md`), where the guard keeps
  principals apart otherwise (SEC-0081).
- **Decision:**
  - A handler's head is an Emacs error symbol, a list of them, or `t`; it matches a raised
    value whose conditions include one of them. The conditions are Emacs's
    (`lisp/control/condition.rkt`): each symbol with its parents up to `error` (`quit`
    stands alone). The library signals by name: `user-error` (a child of `error`),
    `search-failed`, `invalid-regexp`, `args-out-of-range` (`number-sequence` with SEP 0,
    `string-to-number` with a bad BASE). Racket's and the core's exceptions are given
    Emacs's symbol: division by zero `arith-error`, arity `wrong-number-of-arguments`,
    an unbound variable `void-variable`, a non-procedure called `invalid-function`, an
    index or position out of range `args-out-of-range`, any other contract error
    `wrong-type-argument`, a missing file `file-missing` (a `file-error`), the core's
    `read-only` `buffer-read-only`, its `quit` `quit`, anything else `error`. A handler
    with no forms answers nil. These are still `exn:fail:user` (or the core's errors), so
    they reach the core as before (kind `control-error`).
  - The match data is kept per principal (`current-package`; the owner is one): what one
    package's code matched, another's and the owner's never see.
- **Alternatives:** a `define-error` on the surface (not needed for Emacs's symbols; can
  come later; `signal` is there, D-19); one match data, as Emacs's (simple, but leaks what the owner
  matched, strings included, to any package).

## D-21 A local package's build directory is not of the package

- **Date:** 2026-12-31
- **Context:** a package read with `#:load-path` whose Rust tests had run held cargo's
  `target`, over the 64 MiB a package may have, so it was refused, with one message that is
  soon gone, and its commands were missing. A smaller `target` would have asked for trust
  again after every build.
- **Decision:** a directory marked with `CACHEDIR.TAG` is left out of a local package's
  content (packages R53). Only files of the content are ever loaded, so nothing in it runs.
  A fetched package is read whole, as before.
- **Alternatives:** what `.gitignore` names (a parser or a run of git at every start, and
  a file could hide itself from the question); a directory named `target` (a package may
  have one).
- **Tested:** `core/src/package/store.rs::a_local_packages_build_directory_is_not_of_it`.
