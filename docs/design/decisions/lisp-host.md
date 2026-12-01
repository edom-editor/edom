# Decisions: the Lisp host (E)

Same format as `../decisions.md`.

## E1 The editor's thread never touches the socket

- **Date:** 2026-11-13
- **Context:** Invariant 5 says input never blocks. A blocking read is the obvious risk, but a
  blocking write is one too: a runtime that stops reading fills the socket buffer (8 KiB by default
  for Unix stream sockets on macOS) and the next reply would hang the input loop.
- **Decision:** Two threads per connection. The reader decodes frames into a bounded queue (256
  messages) and calls the waker. The writer sends frames from an outbox. The thread that owns the
  `Editor` only pops from the first and pushes to the second, so `invoke` and `pump` cannot block
  on I/O. When more than 1 MiB of replies is waiting to be written the owner stops serving
  requests; the inbox then fills, the reader stops reading and the peer's own writes block. Memory
  stays bounded and nothing is dropped.
- **Alternatives:** write on the owner thread with a socket write timeout (a timeout mid-frame
  desynchronises the stream, so every slow reader would have to be killed); non-blocking sockets
  with a hand-written poll loop (needs `libc` or `unsafe`); an async runtime (heavy, and ruled out
  by the workstream brief).

## E2 Deadlines are checked before every message

- **Date:** 2026-11-13
- **Context:** `invoke` must return within its budget even if the peer floods it with requests.
- **Decision:** The serve loop in `invoke` checks the deadline before taking each message, so it
  overruns by at most the one request being served. `pump` is bounded the same way by a pump slice
  (4 ms by default, `LispHost::set_pump_slice`); when it stops early it calls the waker so the
  event loop pumps again. Requests are served strictly in arrival order whichever invoke they
  belong to.
- **Alternatives:** serve "everything queued" in `pump` (a peer that produces requests as fast as
  they are served would hold the frame); cap by message count (the cost per message varies by
  orders of magnitude).

## E3 What ends the session and what does not

- **Date:** 2026-11-13
- **Context:** docs/reference/protocol.md says a malformed known message gets `bad-message` "where a reply
  is possible" and an oversized frame closes the connection. It does not say what happens to the
  other bad inputs.
- **Decision:**
  - Recoverable: a malformed `ops`/`query`/`define-command`/`bind-key` whose `id` can be read gets
    a `bad-message` reply. A malformed `done` whose `id` can be read completes that invoke as
    failed with `bad-message`. Unknown tags and malformed notifications (`gc-pause`, a second
    `hello` or `ready`) are logged and ignored. A `done` for an unknown invoke id is logged and
    ignored.
  - Fatal (socket closed, child killed, `is_alive()` false, outstanding and later invokes fail
    with kind `lisp-dead`): an oversized frame, invalid UTF-8, an s-expression syntax error, a
    frame that is not a message at all, a malformed request or `done` with no readable `id` (the
    peer would wait for an answer that cannot be addressed), EOF, and any write error.
- **Alternatives:** ignore unanswerable requests (the Lisp side then hangs silently, which is
  harder to diagnose than a dead runtime with a reason).

## E4 Requests before `ready` are all served

- **Date:** 2026-11-13
- **Context:** Section 5 shows only `define-command` and `bind-key` between `welcome` and `ready`.
- **Decision:** `ops` and `query` are served there too (an init file may want to read or fill a
  buffer), and `gc-pause` is collected. A `done` before `ready` is ignored. The peer need not wait
  for `welcome` before sending its requests.

## E5 Startup, supervision and cleanup

*Revised by SEC-0085: the host removes every `PLT*` variable and passes `-U -S <root>/lisp`;
`PLTCOLLECTS` is not set.*

- **Date:** 2026-11-13
- **Decision:**
  - The socket lives in a fresh directory created with mode 0700 under the system temp dir, or
    under `/tmp` if the path would exceed the 104-byte `sun_path` on macOS. The listener is closed
    and the socket and directory are removed as soon as the one connection is accepted (or startup
    fails), so nothing is left on disk while the session runs.
  - Startup polls a non-blocking `accept` and `try_wait` every 2 ms. std has no `accept` with a
    timeout, and the poll also notices a child that exits instead of connecting
    (`HostError::Exited`). The poll runs only during startup.
  - `PLTCOLLECTS` is `<root>/lisp:` followed by the inherited value. `<root>` is canonicalised so
    the child does not depend on the working directory. `EDOM_ROOT` is set to the same root.
  - The child is killed (`SIGKILL`) and reaped when the host is dropped, when startup fails, and
    as soon as the connection is found dead. There is no graceful shutdown message.
- **Known gaps:** the kill reaches only the direct child, not processes it started, and if the
  host process itself is killed nothing runs. Both need process groups or `libc`, which the
  `unsafe` ban rules out; the runtime should exit when it reads EOF on the socket.
- **Alternatives:** a thread blocked in `accept` plus a channel (still needs a second mechanism to
  notice the child's exit); keeping the socket file until drop (more to clean up, and a stale path
  that looks connectable).

## E6 A reply too large for a frame becomes an error reply

*Revised: protocol section 11 gained the kind `too-large`, which the host sends.*

- **Date:** 2026-11-13
- **Context:** `buffer-substring` on a very large buffer can produce a reply over the 16 MiB frame
  limit. Sending it would be a protocol error on our side; not answering would hang the peer.
- **Decision:** The host answers that request with `(error "out-of-range" ...)` saying the reply
  exceeds the frame size. Section 11 has no better kind; a `too-large` kind is proposed.

## E7 Test support ships in the crate

- **Date:** 2026-11-13
- **Context:** The host's tests, tests/integration and the bench all want a scriptable Lisp peer,
  and the child-process path needs a runtime that exists before workstream D lands.
- **Decision:** `edom_lisp_host::testing` is a public module (std only, no feature flag) with
  `FakePeer`, `spawn_peer`, a reference `upcase-word` runtime, and `wake_channel` /
  `pump_until_completed` for waiting without sleeps. The crate also builds a small binary,
  `edom-fake-runtime`, that takes the runtime's command line and serves that reference runtime
  over the socket; tests point `HostConfig::racket` at it to cover spawn, environment, timeouts,
  reaping and restart without Racket.
- **Alternatives:** a `test-support` cargo feature (every user has to enable it and the binary
  would need `required-features`; the module is about 300 lines); shell scripts as fake runtimes
  (cannot speak the protocol, and writing then executing a script in a threaded test risks
  `ETXTBSY` on Linux).

## E8 Restart is manual

*Revised by E11: a restart forgets what the old runtime defined, as `reload-init` does.*

- **Date:** 2026-11-13
- **Decision:** `Session::restart_lisp(&config)` replaces the runtime and keeps the editor. The
  host never restarts a runtime by itself. Commands that only the old runtime defined stay
  registered and fail when invoked; removing them needs an `Editor` API to undefine commands.

## E9 The invoke deadline is polled, not left to a timer

- **Date:** 2026-11-14
- **Context:** The bench showed keys that start a slow command blocking for 9 to 36 ms against a
  4 ms budget. The host waited for the budget with `recv_timeout`. macOS fires the timers of a
  process running at reduced priority late, by a multiple of the interval asked for. In a shell
  at nice 19 with utility QoS (how the agents on this machine run), 200 waits each: `sleep(1 ms)`
  took 4.5 ms and later 9 ms at the median, `recv_timeout(4 ms)` 20 ms and later 33 ms,
  `sleep(20 ms)` 85 ms and later 165 ms. A loop of `yield_now` until 4 ms had passed took
  4.00 ms in the same process. Raising the thread's QoS class or running under
  `taskpolicy -l 0 -t 0` changed nothing. A message arriving woke the waiting thread on time, so
  the lateness is in the timer and not in getting the CPU.
- **Decision:** A wait that must keep a deadline (`Connection::recv_deadline`,
  `Connection::wait_uncongested`) polls with `yield_now` once the deadline is within 8 ms, and
  before that blocks for 1/64 of the time left and looks again. An invoke with the default 4 ms
  budget therefore polls for its whole wait: a command that overruns costs up to 4 ms of one
  core, once per command, on the thread that would otherwise be blocked for the same time.
- **Not covered:** a thread that polls can still lose the CPU on a loaded machine; the same
  `yield_now` loop had a p99 of 12 to 20 ms at a load average of 7 to 10. That is scheduling, and
  no wait strategy in the host removes it.
- **Alternatives:** a timed wait for a fixed share of the time left with no polling (the share
  that is safe depends on how late the kernel may be, 4 and 8 times the interval were both seen);
  asking the kernel for a precise timer (needs `libc` or `unsafe`, and the QoS and `taskpolicy`
  attempts above did not help); polling for any budget (an invoke with a 10 s budget, as the
  tests use, would spin a core for 10 s).

## E10 A sandboxed runtime is connected by its stdin

- **Date:** 2026-11-20
- **Context:** the sandbox spike (SEC-0108) wants a profile that denies every network
  operation, Unix sockets included, so the runtime cannot connect to the listening socket
  the host makes today. Passing a descriptor at a number of our choosing (3) needs
  `pre_exec` and `dup2`, which is `unsafe`, or a dependency.
- **Decision:** with `HostConfig::sandbox` set, `child::spawn` makes `UnixStream::pair()`,
  keeps one end and gives the other to the child as its stdin (`Stdio::from(OwnedFd)`,
  safe std), and passes `--socket-fd 0`. The runtime duplicates descriptor 0, puts
  `/dev/null` in its place and makes ports on the duplicate (`unix-socket-adopt`), so that
  nothing reading the standard input reads frames. `Spawned::accept` returns at once: a
  runtime that dies before the handshake shows as the end of the stream. Without a sandbox
  the listening socket is unchanged.
- **Alternatives:** fd 3 through `pre_exec` in a glue module (the allowed ones are another
  crate's); `command-fds` (a dependency for one call); the socket path allowed in the
  profile (a network rule, and a path).

## E11 A restart forgets what the old runtime defined

- **Date:** 2026-11-21
- **Context:** E8 kept the commands only the old runtime defined, registered and failing when
  invoked, because the editor had no API to undefine them. `reload-init` (decision 0035) has
  since gained `Editor::forget_lisp`, which removes them and puts the keymaps back to edom's
  own, so the two ways of replacing a runtime behaved differently.
- **Decision:** `Session::restart_lisp` calls `Editor::forget_lisp` before it spawns the new
  runtime, as `reload-init` does; on a spawn error it also resets the settings the old init
  files set (`Editor::init_settings_loaded`). A key that ran a command only the old runtime
  defined runs edom's own binding again, and the new runtime's registrations take its place.
- **Alternatives:** keeping the stale commands (a key that answers `lisp-dead` or
  `unknown-command` for a command nothing defines any more); `reload-init` keeping them too
  (stale keys after an init file drops them, which decision 0035 rules out).
- **Tested:** `tests/integration/tests/owner_config.rs::restart_lisp_forgets_what_only_the_old_runtime_defined`.
