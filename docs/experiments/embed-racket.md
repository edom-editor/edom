# Experiment G: Racket CS embedded in the Rust process

**Date:** 2026-11-13/14. **Code:** `experiments/embed-racket/` (standalone Cargo project, own
`flake.nix`). **Raw output:** `experiments/embed-racket/results/run-loaded.txt`.

## Question

Can Racket CS be embedded in a Rust process through its C API on macOS/Apple Silicon with the
Nix-provided toolchain, and how does the round-trip latency of calling a Racket procedure
in-process compare with the subprocess transport of `docs/reference/protocol.md` (a length-prefixed
s-expression frame over a Unix socket to a `racket` child, and a reply frame back)?

## Answer in brief

- **Embedding works**, with nothing built from source. The nixpkgs Racket 9.3 package ships
  `lib/libracketcs.a`, `include/racket/{chezscheme,racketcs,racketcsboot}.h` and
  `lib/racket/{petite,scheme,racket}.boot`. Both ways of supplying modules work: pointing
  `racket_boot` at the installation's collections, and a self-contained module image from
  `raco ctool --c-mods` linked into the executable.
- **A direct in-process call is about 100 times cheaper than a socket round trip** at the median
  for a small payload (0.4 to 0.5 us against 47 to 52 us). Through a channel from another thread,
  which is the shape invariant 5 requires, it is 4 to 8 us, so about 10 times cheaper.
- **The subprocess round trip is already small against the budget**: 50 us is 0.6% of the 8 ms
  p99 target. For larger payloads most of the cost is Racket reading and writing s-expression
  text, which embedding does not remove unless values are passed natively.
- **Embedding has costs that the subprocess does not**: an escaping Racket exception exits the
  host process, the collector does not keep up when entered only through short calls, Racket
  threads are frozen while the host is outside `racket_apply`, `racket_boot` replaces the host's
  signal handlers, and the app's main executable needs a JIT entitlement.
- **Recommendation: stay with the subprocess for the MTS.** Details and evidence below.

One finding concerns the main line of work, not only this experiment: **`racket/unix-socket` does
not work with the nixpkgs Racket on macOS** (see "What did not work").

## Environment

| | |
|---|---|
| Machine | Apple M1 Pro, 8 cores (6 performance, 2 efficiency), 16 GiB |
| OS | macOS 27.0.1 (26A434), Darwin 27.0.0 arm64 |
| Racket | 9.3 [cs], `/nix/store/psj355l2rcwd6nalj22pvls675w4qfy0-racket-9.3` (machine type `tarm64osx`) |
| Rust | rustc 1.99.1, cargo 1.99.0, `--release` |
| C compiler | clang 21.1.8 (Nix wrapper) |
| nixpkgs | `2074cc672349f14240fb7ea90d509e0b643e9dd4` (the root `flake.lock`, copied) |

**Load caveat.** Other edom workstreams were building on the same machine throughout. The 1-minute
load average was about 8 to 10 during the first runs and between 100 and 180 during the full
recorded run, on 8 cores. I waited about 25 minutes for a quiet window and did not get one.
Medians were stable across runs at every load level. **p99 and max are dominated by the scheduler
and must not be read as properties of either transport.** A rerun on an idle machine is one
command (see "How to reproduce").

## Method

`experiments/embed-racket/` builds one binary, `embed-racket`, with one probe per invocation.

- `racket/upcase.rkt` exports `upcase` (string to string, `string-upcase`) and
  `frame-text->reply-text`, which reads one request `(upcase "text")` from a string and writes
  `(ok "TEXT")` to a string. The second is everything the subprocess does per request except
  socket I/O.
- **In-process** (`inproc`): Racket is booted on a spawned OS thread named `racket`. Three shapes
  are timed, each for an 11-byte and a 4 KiB ASCII payload:
  1. *direct, native string*: on the Racket thread, `Sstring_utf8` in, `racket_apply`, code
     points copied out into a Rust `String`;
  2. *direct, s-expression text*: the same call path, but the argument and result are
     protocol-style s-expression text that Rust writes and parses;
  3. *via channel*: the main thread sends a boxed job over `std::sync::mpsc` to the Racket thread
     and blocks on a reply channel (native strings).
- **Subprocess** (`subproc`): the host binds a Unix socket, spawns
  `racket racket/server.rkt --socket <path>` (compiled with `raco make`), accepts one connection,
  and exchanges frames as in `docs/reference/protocol.md` section 2 (u32 big-endian length, one
  s-expression).
- Each case: warm-up of N/10 calls, then N timed calls with `Instant`. Every reply is checked
  against the expected string. N = 20000 in the recorded runs.
- Other probes: `gc` (does a collection stop another host thread), `mem` (heap growth under
  repeated calls), `sched` (Racket threads and `sleep`), `host` (signal handlers, OS threads),
  `raise` (escaping exception), `xthread` (call from a second OS thread).

Marshalling is included in every figure: building the argument, copying the result out, and for
the s-expression cases writing and parsing the text on the Rust side.

## Results

### Latency

Full recorded run (N = 20000, load average 160 to 180):

| Case | p50 us | p99 us | max us | mean us |
|---|---:|---:|---:|---:|
| in-process, direct, native string, 11 B | 0.375 | 1.375 | 583.5 | 0.471 |
| in-process, direct, s-expression text, 11 B | 3.500 | 15.75 | 104937 | 10.76 |
| in-process, via channel from another thread, 11 B | 7.500 | 583.8 | 60094 | 43.11 |
| **subprocess, Unix socket, s-expression frames, 11 B** | **47.25** | 2599 | 16109 | 243.8 |
| in-process, direct, native string, 4 KiB | 24.88 | 213.8 | 46391 | 70.98 |
| in-process, direct, s-expression text, 4 KiB | 197.9 | 8920 | 100587 | 591.8 |
| in-process, via channel from another thread, 4 KiB | 49.63 | 4834 | 103857 | 282.0 |
| **subprocess, Unix socket, s-expression frames, 4 KiB** | **1060** | 13642 | 90418 | 1953 |

Earlier runs of the same cases (N = 20000, load average about 8 to 10; the in-process run used an
earlier commit of the same measurement code):

| Case | p50 us | p99 us | max us | mean us |
|---|---:|---:|---:|---:|
| in-process, direct, native string, 11 B | 0.458 | 1.750 | 49.79 | 0.519 |
| in-process, direct, s-expression text, 11 B | 4.292 | 22.08 | 154.8 | 5.376 |
| in-process, via channel from another thread, 11 B | 4.291 | 38.25 | 15556 | 9.027 |
| **subprocess, Unix socket, s-expression frames, 11 B** | **51.83** | 279.0 | 40980 | 97.23 |
| in-process, direct, native string, 4 KiB | 29.71 | 90.25 | 470.5 | 33.08 |
| in-process, direct, s-expression text, 4 KiB | 269.0 | 929.8 | 51867 | 343.9 |
| in-process, via channel from another thread, 4 KiB | 40.46 | 230.3 | 33900 | 64.26 |
| **subprocess, Unix socket, s-expression frames, 4 KiB** | **384.5** | 9919 | 99836 | 693.4 |

Reading the medians:

- Small payload: direct call 0.4 to 0.5 us, channel hop 4 to 8 us, socket 47 to 52 us. The
  boundary crossing itself is negligible; the channel's cost is waking a parked thread, and the
  socket's cost is two such wake-ups across processes plus the frame work.
- With the s-expression encoding kept and only the socket removed, the small call costs about
  4 us, so about 45 us of the subprocess round trip is socket and process switching.
- 4 KiB payload: `string-upcase` on 4096 characters with native strings costs 25 to 30 us.
  Reading and writing the same text as an s-expression inside Racket costs 200 to 270 us with no
  socket at all. In the subprocess that encoding work is most of the 385 us measured at low load.
  (The 1060 us median in the loaded run is the one median that moved with load; I do not have an
  explanation beyond contention between the two processes.)
- The tails in both tables are scheduler noise (see the load caveat). I could not measure a clean
  p99 for either transport.

### Startup and memory

| | In-process, installation collections | In-process, module image in the executable | Subprocess |
|---|---:|---:|---:|
| `racket_boot` | 68 ms / 128 ms | 460 ms | n/a |
| `namespace-require racket/base` | 37 ms / 156 ms | 5 ms | n/a |
| `dynamic-require` of the module | 0.4 ms / 2.1 ms | 0.3 ms | n/a |
| Start to first reply | **106 ms** / 288 ms | 468 ms | **235 ms** / 155 ms |
| RSS after first reply | 78.1 MiB (whole process, 5.8 MiB before boot) | 81.8 MiB | child 79.8 MiB + host 5.9 MiB |

Where two figures are given, the first is from the load-10 run and the second from the load-160
run. The module-image variant was measured only under heavy load (and once at 593 ms, also under
load), so its 460 ms `racket_boot` is not comparable with the 68 ms figure; I have no low-load
number for it. Startup is the same order of magnitude either way and memory is the same: an
embedded runtime saves a process, not memory.

Sizes: `petite.boot` 12.0 MB, `scheme.boot` 7.7 MB, `racket.boot` 33.0 MB (52.7 MB, needed by
both the embedded runtime and any bundled `racket`; the Nix `bin/racket` is 54 MB because it
carries them). The `raco ctool --c-mods` image for `upcase.rkt` with `racket/base` and its
dependencies is 2.0 MB compiled (a 6.8 MB C file). The experiment's executable is 3.9 MB
including that image.

### Garbage collection

Does a Racket collection stop other threads of the host process? The `gc` probe runs a spinning
watcher on the main thread that records every gap over 50 us between two clock reads, while the
Racket thread forces major collections.

| Live heap (`current-memory-use`) | `(collect-garbage 'major)` p50 / max | shortest major | longest watcher gap overlapping a major |
|---|---:|---:|---:|
| 72 MiB | 14.4 ms / 56.9 ms | 7.5 ms | 34.6 ms |
| 238 MiB | 71.7 ms / 206.6 ms | 42.8 ms | 25.2 ms |

With the 238 MiB heap every one of 20 major collections lasted at least 42.8 ms, and no watcher
gap that overlapped one exceeded 25.2 ms; the watcher was stopped for a median 11.9% of each
collection, while in the 3-second control with Racket idle it was stopped 61% of the time by
machine load alone. So the collector did not stop the host thread. The 72 MiB case is
inconclusive on its own because collections were shorter than the scheduler gaps. This agrees
with the documented model: only OS threads known to Chez Scheme take part in a collection. I
could not measure this on an idle machine.

Pause lengths as the Racket thread sees them (these would be the stall of any command in flight,
in either transport): a forced major collection took 14 ms (72 MiB live) and 72 ms (238 MiB live)
at the median in the recorded run. Two earlier runs of the same probe gave medians of 11 ms and
179 ms (load about 10) and 28 ms and 932 ms (load 30 to 64), so these figures are only good to
an order of magnitude. An allocating call (`(churn 20000)`, about 1.0 to 1.8 ms of work) reached
12.7 to 113 ms at p99 across runs, which mixes collector pauses with scheduler noise. Forced minor
collections with nothing newly allocated took 5 to 8 us. These are not the GC pause distribution
that MTS criterion 7 asks for; they only show the order of magnitude.

**The collector does not keep up when Racket is entered only through short calls.** The `mem`
probe makes rounds of 20000 calls with a 4 KiB payload and reports after each round:

| Mode | `current-memory-use` plateau | RSS plateau | After one explicit major collection |
|---|---:|---:|---:|
| s-expression text (each call runs ports, reader, printer) | 115.5 MiB | 116 to 163 MiB | 53.7 MiB |
| native string (each call is one `string-upcase`) | 690 MiB | 0.95 to 1.3 GiB | 53.7 MiB |
| native string, plus `(collect-garbage 'minor)` every 1000 calls | 86 to 90 MiB | 130 to 136 MiB | 53.7 MiB |
| subprocess doing the same s-expression work, child RSS at exit | | 49 to 54 MiB | |

The live data is 54 MiB in every case. With short native calls the heap sits at 690 MiB and the
process at around 1 GiB or more. `current-gc-milliseconds` does advance in that mode, so collections
happen, but far later than in the standalone runtime. I did not find the cause in the time box;
the `racket_apply` documentation says that after the procedure returns "all Racket thread
scheduling in the main Racket place is suspended. No garbage collections will occur", so the
collector only has the inside of each call to work in. An embedding host would have to schedule
collections itself (the third row), which puts GC timing policy in edom's hands.

### Threading and scheduling

- **Boot thread.** `racket_boot` works on a spawned thread as well as on the main thread, with
  Rust's default 2 MiB thread stack. All calls in the measurements are made on the thread that
  booted. The process's main thread stays free for the window event loop.
- **A second OS thread.** In the `xthread` probe a second OS thread called `Sactivate_thread`
  (returned 1) and then `racket_apply` 1000 times while the boot thread was parked: 1000 of 1000
  calls returned the right result and the boot thread still worked afterwards. This is one
  observation outside the documented contract ("procedures are called in the original Racket
  thread of the main Racket place"), not something to build on. The documentation also says that
  an activated thread that is not running Scheme code "prevents garbage collection in all other
  running threads", so a second thread would have to deactivate itself whenever it waits.
- **Racket threads are frozen outside `racket_apply`.** A Racket thread ticking every 1 ms did
  not advance at all during 300 ms in which the host was outside `racket_apply` (count 0 in every
  run). Inside a call it advanced: 15 to 58 ticks during a 300 ms `(sleep 0)` loop and 43 to 126
  during `(sleep 0.3)`, varying with machine load (one earlier build showed 1 tick in the `(sleep 0)` loop on six runs; I did
  not find out why). So timers, `sync` on ports, and any Lisp-side background work only run while
  the host is blocked inside a call. A design that wants them needs a Racket-side main loop that
  the host enters once and talks to over a queue, which is the subprocess architecture again
  inside one address space.
- **No helper threads.** The process had 1 OS thread before boot, 2 after (main plus the Racket
  thread), and still 2 after a major collection.
- **Signals.** `racket_boot` installed handlers for SIGHUP, SIGINT, SIGQUIT, SIGILL, SIGFPE,
  SIGBUS, SIGSEGV and SIGTERM and changed the flags of SIGPIPE. SIGBUS and SIGSEGV had handlers
  from the Rust runtime (stack-overflow detection) that were replaced.
- **Exceptions.** `racket_apply` "must not raise an exception or otherwise escape". When one did
  (`(quotient 1 0)`), the message was printed and **the whole process exited with status 0**;
  `racket_apply` never returned. With the handler inside Racket (`with-handlers`) the call
  returned the message normally. Every entry point would need a catch-all wrapper, and `exit`,
  custodian shutdown and uncaught errors in other Racket threads remain ways for Lisp code to
  take the editor down.
- **Preemption.** I did not test interrupting a runaway call. In the subprocess design the host
  can stop waiting at the deadline and, in the last resort, kill the child. In-process the host
  thread can also stop waiting, but the only way to stop the computation is Racket-level
  (a break delivered by a watchdog Racket thread, which runs only while the call is in progress);
  the host cannot kill it without killing itself.

What this means for invariant 5 ("Input never blocks"): the measurements say an embedded runtime
on its own OS thread would not stall the input thread through GC, and the channel hop is cheap.
They also say the embedded runtime must be treated exactly like the child process is today
(own thread, message queue, deadline on the reply). Embedding does not license calling Lisp from
the input loop.

### Build and distribution

- **Link line.** `libracketcs.a` leaves `LZ4*`, `gz*`, `setupterm`/`tputs`/`cur_term`, `iconv*`
  and CoreFoundation string functions undefined. The experiment's flake adds `lz4`, `zlib`,
  `ncurses` and `libiconv` to the shell; `build.rs` links them dynamically plus
  `-framework CoreFoundation`. The resulting executable refers to four dylibs in `/nix/store`.
- **Macros.** Most of `chezscheme.h` is macros with constants specific to the machine type
  (`Sstring_ref`, `Scar`, `Sfixnum`, ...), and `racket_boot_arguments_t` may grow. A small C
  shim compiled against the installed headers covers both; `build.rs` invokes `cc` and `ar`
  directly, so there are no crate dependencies.
- **Boot files** must be on disk or in the executable (`boot1_data` etc.); the experiment reads
  them from the Nix store path.
- **Modules.** Either a `collects` and `etc` directory at run time (the installation's compiled
  files are 318 MB, though an app needs a fraction), or a `raco ctool --c-mods` image built at
  compile time. `build.rs` does the latter in about 8 s and `EDOM_EMBED_MODS=1` selects it at
  run time. Code loaded later (user init files, packages, elisp-lite sources) still needs the
  expander and compiler in the image or on disk.
- **Code signing.** Tested with ad hoc signatures and the Hardened Runtime flag
  (`codesign -s - -o runtime`); notarization was not tested.
  - No entitlements: the dynamic loader refuses the Nix-store dylibs,
    `Library not loaded: ...liblz4.1.dylib ... not valid for use in process: mapping process and
    mapped file (non-platform) have different Team IDs`, exit status 134. A real bundle would
    ship those libraries signed by the same identity or link them statically.
  - `disable-library-validation` only: the process dies inside `racket_boot` with no message,
    exit status 133 (SIGTRAP).
  - `disable-library-validation` plus either `allow-jit` or `allow-unsigned-executable-memory`:
    boots and runs normally. (Racket's documentation names the second; `libracketcs.a` uses
    `pthread_jit_write_protect_np`, and the first was enough here.)

  A bundled `racket` child needs the same entitlement on its own executable (the Nix `racket` is
  signed with `allow-jit`, `allow-unsigned-executable-memory`, `disable-library-validation`),
  so the subprocess does not avoid the entitlement; it keeps it off the app's main executable.

## What worked

- Booting Racket CS 9.3 from Rust with the Nix-provided static library, headers and boot files,
  on a non-main thread, on the first attempt.
- `racket_namespace_require`, `racket_dynamic_require` of a `(file ...)` module path and of a
  `'name` module from the embedded image, `racket_apply`, `Sstring_utf8`, `Scons`,
  `Slock_object` to keep procedure values across calls.
- `raco ctool --c-mods` from the Nix package, and booting with an empty collection path.

## What did not work

- **`racket/unix-socket` on the nixpkgs macOS build.** The first version of the baseline server
  used `unix-socket-connect` and failed with

  ```
  unix-socket-connect: unix domain sockets are not supported on this platform
  ```

  nixpkgs builds Racket for Darwin as a Unix-style installation: `(system-type 'os)` is `unix`,
  `(system-type 'os*)` is `darwin`, and the library subpath is `aarch64-darwin`. The library's
  platform check (`unix-socket-lib/racket/private/unix-socket-ffi.rkt`) accepts `macosx`, or
  `unix` with a subpath ending in `-linux` or `bsd`, and treats everything else as unsupported.
  `docs/reference/protocol.md` section 1 has the runtime connect to a Unix socket, so **`lisp/runtime/` will
  hit this**. `experiments/embed-racket/racket/server.rkt` contains a working replacement:
  `socket`, `connect` and `fcntl(O_NONBLOCK)` through `ffi/unsafe`, then
  `unsafe-file-descriptor->port`. Two details cost a crash each: `fcntl` is variadic and needs
  `#:varargs-after 2` on arm64 Darwin, and `unsafe-socket->port` given a raw descriptor ended in
  `invalid memory reference. Some debugging context lost`. Another route that needs no FFI in
  Racket is for the host to hand the child one end of a `socketpair` as stdin/stdout; I did not
  try it.
- **A quiet machine.** See the load caveat; no clean tail latencies.

Not attempted: `Racket.framework` (the Nix package has only the static library, which was
enough), boot files embedded in the executable, a statically linked lz4/zlib/ncurses/iconv,
notarization, breaking a runaway call, more than one place.

## Recommendation

**Stay with the subprocess transport for the MTS.**

1. *The latency it costs is small against the gate.* About 50 us per round trip at the median.
   A command that makes five round trips spends 0.25 ms of an 8 ms budget in transport. The
   transport becomes a problem only for commands that make on the order of a hundred round trips
   per keystroke, and the cheaper fixes for that are in the protocol (batching queries, or a
   Lisp-side shadow of the text it is editing), not in the process model.
2. *Embedding does not remove the thread hop.* Invariant 5 puts the runtime on its own thread
   either way, so the comparison that matters is 4 to 8 us against 47 to 52 us, not 0.4 us.
3. *For non-trivial payloads the encoding dominates, not the socket.* 4 KiB of text costs 200 to
   270 us to read and print as an s-expression inside Racket, in-process. If transport cost ever
   matters, measure a binary or length-prefixed string encoding on the existing socket first.
4. *Embedding moves risk into the editor process.* An escaping exception or `exit` in Lisp ends
   the app; the collector needs host-driven scheduling to avoid a heap ten times the live size;
   Racket threads and timers stop whenever the host is not inside a call; signal handlers are
   replaced; a runaway command cannot be killed. Each has a workaround, and each workaround is
   design and testing work the MTS does not need.
5. *It stays available.* The answer to "can it be embedded with this toolchain" is yes, with no
   source build, so the option does not need to be protected by doing it early. If the latency
   bench (criterion 7) later shows transport as a real share of keystroke-to-pixel time, this
   directory is a working starting point, and the first thing to settle would be the GC
   scheduling and exception policy above.

What would change this recommendation: a measured p99 on an idle machine in which socket wake-ups
(not Racket work, not GC) are a material share of the 8 ms; or the "one shared core IR, no
marshalling" goal reaching a point where Lisp values must be reachable from Rust without copying,
which no socket can provide.

## How to reproduce

From the repository root:

```
nix develop ./experiments/embed-racket -c ./experiments/embed-racket/run.sh 20000
```

That runs `raco make`, `cargo build --release` and every probe. Individual probes:
`./target/release/embed-racket inproc|subproc|gc|mem|sched|host|raise|xthread` inside
`nix develop ./experiments/embed-racket`, from `experiments/embed-racket/`.
`EDOM_EMBED_MODS=1` selects the module image linked into the executable.
