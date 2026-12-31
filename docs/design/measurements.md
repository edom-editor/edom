# Measurements

Bench results with dates and machine info. Target: keystroke-to-pixel p99 under 8 ms with Lisp in
the loop. Every entry states pass or fail.

Scale: the gate's engine scenarios (`bench/src/gate.rs`) draw at display scale 2.0, the
session scenarios' render stage (`bench/src/render_stage.rs`) at 1.0; the frame sizes below
are in pixels either way (`spec/engine/rendering#R59`).

## 2026-11-28: libghostty-vt ReleaseSafe against ReleaseFast (SEC-0176; no verdict, not a latency run)

What turning Zig's safety checks on costs the terminal parser (spec/platform/terminals.md#R176):
`cargo run --release -p edom-terminal --example throughput`, 64 MiB per run in 64 KiB
pieces, median of 5 runs, the same binary linked first against the `ReleaseFast` build
(`/nix/store/bd2nhfpk…-libghostty-vt-1.0.1`) and then the `ReleaseSafe` one
(`/nix/store/frs4yb5m…-libghostty-vt-1.0.1`), both `-Dcpu=baseline`, two runs of each,
alternated. Apple M1 Pro, macOS 27.0.1, load average 2.3 to 2.7, `nice -n 19`.

MB/s, `feed` alone (run 1, run 2):

| Output | Grid | ReleaseFast | ReleaseSafe | Change |
|---|---|---:|---:|---:|
| plain ASCII lines | 80x24 | 827, 898 | 617, 614 | about -28% |
| plain ASCII lines | 200x60 | 813, 878 | 644, 644 | about -24% |
| SGR-heavy | 80x24 | 196, 204 | 172, 172 | about -14% |
| SGR-heavy | 200x60 | 196, 203 | 172, 172 | about -14% |
| UTF-8 with wide characters | 80x24 | 273, 276 | 230, 231 | about -16% |
| UTF-8 with wide characters | 200x60 | 266, 268 | 222, 224 | about -17% |

`feed` with `take_dirty` per piece moves the same way (609 to 619 MB/s for plain ASCII,
162 to 169 SGR-heavy, 219 to 230 UTF-8 with ReleaseSafe). The slowest case, 172 MB/s,
takes a 64 KiB piece in about 0.4 ms, within the 0.5 ms TERM-0003 allowed the reader
thread's hold of the lock at 130 MB/s: the checks stay on.

## 2026-11-22: the sandbox started only for something to run, after the first frame (SEC-0157; PASS for the latency gate with and without it, 18 of 18 cases in each of four runs)

Apple M1 Pro, 8 cores, 16 GiB, macOS 27.0.1, rustc 1.99.1, Racket 9.3 CS (Nix); load average
3.0 to 5.7, nothing else building.

- **An owner with only native packages** (the owner's configuration: helia, agda,
  remote-control) and a package store: no sandbox process starts
  (`SandboxState::Idle`; `tests/integration/tests/sandbox.rs::no_sandbox_runs_while_nothing_is_to_run_in_it`
  counts none among the test's children). Nothing is spent: the second runtime's 110 to
  140 MiB and its start are paid only once a fetched package loads, and then off the
  editor's thread (the handshake of a sandbox given no file runs on a thread of its own).
- **With `--package` files** (`sandbox::sandbox_costs`, dev build, five sessions of each
  kind alternating, two guarded packages): what the app waits for before its first frame is
  now the owner's runtime alone; the sandbox, spawned beside it, is waited for at the first
  key or pump.

| | one runtime | owner's + sandbox |
|---|---|---|
| the owner's runtime `ready` (what precedes the first frame), median of 5 | 379 ms (373 to 389) | 269 ms (259 to 283) |
| both `ready` (`settle_sandbox`), median of 5 | 379 ms | 501 ms (495 to 533) |
| idle RSS | 173 MiB | 143 + 140 to 149 MiB |
| stub round trip to the guarded package's command, p50 / p99 | 0.15 to 0.16 / 0.27 to 0.37 ms | 0.16 / 0.28 to 0.38 ms |

  The owner's runtime is ready sooner with the sandbox because the guarded packages load
  in the other process.

- **The latency gate** (release, `edom-bench --keys 1000 --warmup 100 --require-lisp
  --markdown`; "sandbox" is `EDOM_BENCH_SANDBOX=1`, which now gives the gate's session a
  stub guarded package so that the sandbox starts, checked with `pgrep`). Keystroke-to-GPU-done
  p50 / p99 in µs, runs in this order:

| Case | one runtime (load 4.7) | sandbox (load 3.6) | sandbox (load 3.9) | one runtime (load 3.4) |
|---|---|---|---|---|
| native-typing empty | 2174 / 3393 | 1996 / 3580 | 2427 / 5464 | 2337 / 5651 |
| native-typing prefilled | 2135 / 2806 | 2173 / 3723 | 2714 / 5427 | 2674 / 5590 |
| lisp-command empty | 1980 / 3210 | 2004 / 3494 | 2037 / 3744 | 2415 / 5183 |
| lisp-command prefilled | 2159 / 3318 | 2174 / 3716 | 2193 / 3751 | 2707 / 5500 |
| lisp-in-loop idle | 2083 / 2684 | 2020 / 3883 | 2375 / 5228 | 2376 / 5124 |
| lisp-in-loop busy | 2225 / 6554 | 2262 / 6631 | 2578 / 6914 | 2544 / 6976 |
| fake-peer 0 ms | 1823 / 2586 | 1862 / 3369 | 2277 / 4886 | 2220 / 4370 |
| fake-peer 1 ms | 1822 / 3353 | 1843 / 3430 | 1876 / 3827 | 1821 / 3382 |
| fake-peer 20 ms | 1869 / 6219 | 1894 / 6210 | 1927 / 6296 | 1929 / 6322 |
| advice-hooks local-hooks | 1801 / 2650 | 2465 / 5214 | 2039 / 4280 | 2367 / 5423 |
| advice-hooks advised-native | 2316 / 4196 | 2518 / 5341 | 2110 / 4245 | 2097 / 4086 |
| advice-hooks advised-lisp | 1862 / 3252 | 2477 / 5337 | 2075 / 4572 | 2446 / 5370 |
| keymap-layers | 1638 / 3184 | 2282 / 4697 | 1619 / 3138 | 2376 / 5326 |
| prompt-annotations | 2480 / 4890 | 3741 / 7384 | 3457 / 7157 | 4116 / 7424 |
| progress native-reporters | 1821 / 3890 | 2348 / 4565 | 2443 / 5450 | 2390 / 5070 |
| progress lisp-reporter | 2014 / 3757 | 1829 / 3764 | 2515 / 5692 | 2403 / 5135 |
| large-syntax | 2893 / 5713 | 3220 / 6309 | 3166 / 5876 | 2951 / 5792 |
| overlays | 3036 / 4775 | 3788 / 6383 | 3791 / 5875 | 3407 / 6165 |

  All pass. The last run without the sandbox is as slow as the two with it: the spread is
  the machine's (prompt-annotations' p99 within 0.6 ms of the target in three runs, as on
  2026-11-20). No sandbox cost on the owner's keys can be told from this noise.

## 2026-11-22: the sandbox of guarded packages beside the owner's runtime (SEC-0150; PASS for the latency gate with and without it, in 18 of 18 cases each run)

Apple M1 Pro, 8 cores, 16 GiB, macOS 27.0.1 (26A434), rustc 1.99.1, Racket 9.3 CS (Nix). Load
average 3.1 to 5.4, nothing else building.

**Startup, memory, round trip.** Dev build, `cargo test -p edom-integration --test all --
--ignored --nocapture sandbox::sandbox_costs sandbox::sandbox_per_package_costs`. Five
sessions of each kind, alternating, each with edom's init, the `C-c` prefix fixture and two
guarded packages (`toy-lisp`, `sandbox-noop`). Without the sandbox, the packages load in the
owner's runtime; with it, in the sandbox, which is spawned beside the owner's and waited for
after it.

| | one runtime | owner's + sandbox |
|---|---|---|
| boot to `ready` of both (`Session::with_lisp`), median of 5 | 407 ms (387 to 731) | 562 ms (518 to 611) |
| idle RSS 0.5 s after `ready` | 173.5 MiB | 143.2 + 141 = 284 MiB |
| stub round trip to the guarded package's command, p50 / p99 of 500 | 0.16 / 0.31 to 2.67 ms | 0.17 / 0.32 to 0.42 ms |
| building the sandboxed command | | 0.9 ms |

| Sandboxes (one package each) | boot of all, side by side | their RSS |
|---|---|---|
| 1 | 433 ms | 140.0 MiB |
| 3 | 1043 ms | 420.0 MiB (140 each) |
| 6 | 2205 ms | 832.5 MiB (139 each) |

- **The second runtime costs about 110 MiB** (the packages' 30 MiB move with them) and
  about 150 ms more to `ready`: both boot at once, so the CPU is shared, and the session
  waits for the sandbox after the owner's. The owner's own `ready` does not wait for it.
- **One sandbox per package** costs a runtime each, linearly: 140 MiB and roughly 350 ms of
  CPU per package. Twelve fetched packages would be 1.7 GiB. Hence one shared sandbox
  (SEC-0150).
- **A guarded command's round trip** into the sandbox is that of today's runtime: the host
  routes by the command's connection, and nothing on that path is per-call.

**The latency gate** (`edom-bench --keys 1000 --warmup 100 --require-lisp --markdown`,
release build, runs alternating; "sandbox" sets `EDOM_BENCH_SANDBOX=1`, which starts the
sandbox beside the gate scenarios' owner runtime; checked with `pgrep` that its
`--sandboxed` racket ran). Keystroke-to-GPU-done, p50 / p99 in µs. **PASS in 18 of 18 cases
in all four runs.**

| Case | one runtime (load 5.0) | sandbox (load 3.2) | one runtime (load 3.3) | sandbox (load 3.1) |
|---|---|---|---|---|
| native-typing empty | 2403 / 4176 | 2403 / 3420 | 2230 / 3665 | 2236 / 3449 |
| native-typing prefilled | 2709 / 3332 | 2532 / 3457 | 2527 / 3650 | 2575 / 3302 |
| lisp-command empty | 2407 / 4105 | 1991 / 3290 | 2295 / 3869 | 2363 / 4030 |
| lisp-command prefilled | 2531 / 3952 | 2677 / 3949 | 2538 / 3809 | 2626 / 4259 |
| lisp-in-loop idle | 2217 / 3579 | 2341 / 4033 | 2210 / 3380 | 2260 / 3715 |
| lisp-in-loop busy | 2278 / 6821 | 2371 / 6817 | 2294 / 6790 | 2508 / 6929 |
| fake-peer 0 ms | 2231 / 3391 | 2207 / 3238 | 2107 / 3376 | 2255 / 3868 |
| fake-peer 1 ms | 2079 / 3621 | 1819 / 3315 | 2215 / 3702 | 2220 / 3738 |
| fake-peer 20 ms | 2093 / 6615 | 1816 / 6179 | 2239 / 6666 | 2246 / 6682 |
| advice-hooks local-hooks | 2112 / 3489 | 1818 / 2392 | 2411 / 3911 | 2502 / 3876 |
| advice-hooks advised-native | 2373 / 3726 | 2501 / 5008 | 2496 / 4266 | 2389 / 2992 |
| advice-hooks advised-lisp | 2124 / 4104 | 2290 / 6097 | 2483 / 4629 | 2040 / 4049 |
| keymap-layers | 2021 / 3154 | 1603 / 2315 | 1599 / 2333 | 2275 / 3224 |
| prompt-annotations | 3898 / 6212 | 4073 / 6245 | 2437 / 4383 | 3364 / 6177 |
| progress native-reporters | 2248 / 3157 | 2390 / 3865 | 2351 / 3361 | 2442 / 3478 |
| progress lisp-reporter | 2626 / 4253 | 2568 / 4973 | 2375 / 3542 | 2199 / 3627 |
| large-syntax | 3080 / 5493 | 2895 / 5212 | 2998 / 5479 | 2852 / 4984 |
| overlays | 2937 / 3972 | 3305 / 4225 | 3525 / 5205 | 3304 / 5047 |

The differences go both ways and are within the spread between two runs of one kind: the
owner's keystroke path takes a lock on the queues the two hosts share a few times a key,
and sends nothing to an idle sandbox.

**elisp-lite's depth and catches as thread cells** (SEC-0152): `(fib 22)`, 57,000 calls,
compiled, minimum of 7: 3.17 ms before, 3.94 ms after, about 13 ns a call.

## 2026-11-20: the sandbox spike, a Seatbelt-confined runtime against today's (SEC-0108; no verdict, nothing on the key path changed)

Apple M1 Pro, 8 cores, 16 GiB, macOS 27.0.1 (26A434), rustc 1.99.1, Racket 9.3 CS (Nix,
ad-hoc signed, no hardened runtime), **dev** build of `edom-integration`, run at normal
priority; load average 6 to 8, nothing else building. `cargo test -p edom-integration
--test all -- --ignored --nocapture sandbox::sandbox_costs`: five sessions of each kind,
alternating, each with edom's init, the `C-c` prefix fixture and two guarded packages
(`toy-lisp`, and `sandbox-noop`, a command that does nothing).

| | today's runtime | sandboxed |
|---|---|---|
| boot to `ready` (`Session::with_lisp`), median of 5 | 345 ms (335 to 454) | 373 ms (350 to 440) |
| idle RSS of the runtime, 0.5 s after `ready` | 143.4 MiB | 143.5 MiB |
| stub round trip (core invokes a guarded package's command, it replies), p50 / p99 of 500 | 0.17 / 0.41 to 1.35 ms | 0.16 / 0.34 to 0.87 ms |
| building the sandboxed command (Mach-O header of racket and its libraries, the profile) | | 0.5 ms |
| `sandbox-exec -p PROFILE /usr/bin/true` less `/usr/bin/true`, median of 30 | | 9.7 ms |

- **Boot** costs about 30 ms more, of which 10 ms is `sandbox-exec` compiling and applying
  the profile; the rest is the checks on the files Racket opens while it loads. Within the
  spread of either kind.
- **Memory** is the same process: Seatbelt adds nothing measurable. The design's +80 to 150
  MB is for a *second* runtime beside the owner's, which this spike does not start.
- **The round trip** is unchanged: the socket is inherited, so reading and writing it
  passes no sandbox check, and a guarded command's cost is the runtime's own (its thread,
  SEC-0081). What step 2's router adds on top is not measured here.
- **JIT and hardened runtime on Apple Silicon:** Racket CS 9.3 boots and runs under the
  profile, which must allow `dynamic-code-generation` (Chez maps code with MAP_JIT; without
  it the process dies with SIGTRAP at start) and `sysctl-read` (without it, SIGABRT in
  libSystem's start). Nix's racket has no hardened runtime. A copy signed with
  `--options runtime` dies with SIGTRAP unless it has `com.apple.security.cs.allow-jit`
  (and `disable-library-validation`, for the Nix libraries signed by no team); with both it
  boots under the profile too. Seatbelt's `dynamic-code-generation` and the entitlement are
  separate gates: a signed app bundle's racket needs both.

## 2026-11-20: test binaries merged per crate, and the suite under nextest (decision 0153; no verdict; machine loaded)

Apple M1 Pro, 8 cores, 16 GiB, macOS 27.0.1, rustc 1.99.1, dev profile with
`CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0`, `CARGO_BUILD_JOBS=4`, `nice -n 19`,
target directory shared with other worktrees. Other work ran throughout (load average 10
to 60 by the end); the before and after builds ran within the hour, in the same order of
steps. Before: main at 44d01c6d, a test binary per `tests/*.rs` file. After: branch
`test-round`, one `tests/all.rs` per crate.

| | before | after |
|---|---|---|
| test executables in `target/debug/deps` | 186, 9.14 GB | 58, 2.03 GB |
| `target/debug/deps` | 9.8 GB | 3.1 GB |
| `target/debug` | 13 GB | 6.3 GB |
| clean `cargo test --workspace --no-run` | 2 min 55 s | 1 min 53 s |
| touch `core/src/lib.rs`, `cargo test --workspace --no-run` | 87 s | 55 s |
| touch `core/src/lib.rs`, `cargo test -p edom-core --no-run` | 43.6 s | 30.3 s |
| touch one core test file, `cargo test -p edom-core --no-run` | 1.2 s | 7.8 s |

The last row is the price: a change to one test file compiles every test of its crate
again. Running the suite: `cargo test --workspace --no-fail-fast` took 5 min 20 s (every
binary in turn; 2,384 passed); `cargo nextest run --workspace` took 2 min 19 s (139 s,
2,382 run, all passed; the bench's two smoke tests, 79 s each, are the longest).
`just quick` (551 unit tests, 58 Racket checks) takes 9.4 s once built.

## 2026-11-19: the latency gate re-measured, with the paths added since (decisions 0115 to 0118; PASS in 18 of 18 cases in three runs of the final build at load 17 to 20; one run at load 22 FAIL in 3; machine never idle)

Apple M1 Pro (MacBookPro18,3), 8 cores (6 performance, 2 efficiency), 16 GiB, macOS
27.0.1 (26A434), rustc 1.99.1, Racket 9.3 CS, **release** builds
(`CARGO_PROFILE_RELEASE_DEBUG=0`), frames 2560x1600. Built at `nice -n 19`; the
measurements ran at normal priority. Two other builds ran throughout: the
load average (1 minute, at the start of each run) is given per run and was never below
4.5; no run was on an idle machine. `edom-bench --keys 1000 --warmup 100
--require-lisp --markdown` (all scenarios), keystroke-to-submit in ms, p50 / p99 of 1000
keys; "cmd" is the p99 of the case's command keys. Before is the build of that morning (the
original nine cases) and the same core with the new scenarios built against it (the six
others); after is this branch. Before and after alternated, runtime files switched with
them.

**Step 1, the bench as it was** (the morning's build, three runs, load 10.6 to 11.0):
**FAIL in 1 of 27 case runs**: `lisp-in-loop-typing/busy` p99 8.41 ms in the first run
(5.15 and 5.12 in the others). Against 2026-11-16 (p50 / p99): native typing unchanged
(1.00 to 1.03 / 1.30 to 3.75 empty, 1.48 to 1.53 / 1.81 to 2.02 prefilled); `lisp-command
prefilled` **regressed**, 1.31 / 2.87 then, 1.55 to 1.64 / 2.51 to 6.53 now: 9 to 13 of its
40 word commands overran the 4 ms budget and 7 to 10 then failed `stale` (the next key
had changed the buffer). Cause: one Racket collection of 21 to 36 ms in each run (below,
decision 0118).

**The original cases, before / after** (p50 / p99; before: load 11.3 and 5.6; after: load
6.3, then 18.9, 16.6, 20.2):

| Case | Before | After (load 6.3) | After (load 17 to 20, three runs) |
|---|---|---|---|
| native-typing empty | 0.96 / 1.56, 0.92 / 1.24 | 0.99 / 1.60 | 0.98 to 1.31 / 1.99 to 4.75 |
| native-typing prefilled | 1.50 / 2.33, 1.50 / 1.75 | 1.55 / 2.45 | 1.55 to 1.76 / 2.56 to 4.41 |
| lisp-command empty | 0.91 / 1.70, 0.91 / 1.58 | 1.07 / 2.58 | 0.96 to 1.09 / 2.21 to 4.75 |
| lisp-command prefilled | 1.46 / 2.54, 1.40 / 2.29 | 1.67 / 3.96 | 1.54 to 1.73 / 3.39 to 6.93 |
| lisp-in-loop idle | 0.88 / 1.37, 0.91 / 1.24 | 1.06 / 2.67 | 0.93 to 1.03 / 1.99 to 2.89 |
| lisp-in-loop busy | 0.98 / 5.16, 0.93 / 5.10 | 1.04 / 5.39 | 0.98 to 0.99 / 5.53 to 6.01 |
| fake-peer 0 ms | 0.88 / 1.48, 0.90 / 1.34 | 0.99 / 1.97 | 0.89 to 1.04 / 1.61 to 5.85 |
| fake-peer 1 ms | 0.87 / 2.13, 0.89 / 2.28 | 0.99 / 2.89 | 0.92 to 0.98 / 2.56 to 6.26 |
| fake-peer 20 ms | 0.93 / 4.99, 0.89 / 4.99 | 0.94 / 4.96 | 0.89 to 0.96 / 5.06 to 5.59 |

Nothing on these paths changed in Rust; the differences follow the load. A fifth run
after, at load 21.9, failed three cases (native-typing prefilled 14.7, fake-peer 1 ms
11.4 and 20 ms 11.0 at p99), with even the native frames' render CPU at p99 above 5 ms:
the machine, not the editor. The 20 ms fake peer's p99 is the budget plus a frame by
design (F-4).

**The new scenarios** (decision 0115), before (load 7.0 and 4.5) / after (load 6.3; then
the three runs at load 17 to 20):

| Case | Before | After (load 6.3) | After (load 17 to 20) |
|---|---|---|---|
| advice-hooks local-hooks | 0.86 / 1.78, 0.95 / 1.83 | 0.94 to 1.16 / 2.10 to 3.13 (the three runs) | |
| advice-hooks advised-native (every key an invoke) | 1.49 / 4.96, 1.50 / 2.57 | 1.39 to 1.77 / 3.77 to 7.23 (the three runs) | |
| advice-hooks advised-lisp | 0.80 / 1.64, 1.35 / **9.34 FAIL** | 1.00 to 1.30 / 2.66 to 4.86 (the three runs) | |
| keymap-layers | 1.12 / 1.60, 1.79 / 6.96 | 1.24 / 3.33 | 1.08 to 1.19 / 1.95 to 2.67 |
| prompt-annotations | 1.10 / 6.80, 1.77 / **12.67 FAIL** (cmd 7.5, 17.1) | 1.11 / 2.23 (cmd 2.4) | 1.20 to 1.24 / 3.06 to 3.50 (cmd 3.7 to 6.1) |
| progress native-reporters | 0.72 / 1.70, 1.62 / 5.81 | 0.69 / 1.40 | 0.97 to 1.31 / 1.92 to 3.73 |
| progress lisp-reporter | 1.09 / 1.92, 1.44 / 4.30 | 0.73 / 1.38 | 1.02 to 1.25 / 2.33 to 3.32 |
| large-syntax (10 MB) | 3.55 / 4.75, 3.95 / **8.07 FAIL** | 1.13 / 1.88 | 1.37 to 1.76 / 2.52 to 5.98 |
| overlays (50,000 ranges) | 2.25 / 3.56, 2.90 / **8.42 FAIL** | 2.02 / 2.87 | 2.37 to 2.61 / 3.79 to 6.50 |

(The after run at load 6.3 found advice-hooks unavailable: `bench-watch`, the first Lisp
command, ran into the new collection after `ready` and went to the background before
its hooks were checked; the bench now waits for it. Its numbers are from the three runs
at load 17 to 20.) The overlays failure before was the load (nothing changed for it):
its scene build is about 1.3 ms against 0.2 to 0.3 ms without the ranges, all of it the
colour runs of the visible lines.

**What was slow, and why** (in-run detail: dispatch, pump, scene, submission, command
keys):

- **Entering a directory of 50,000 files** in `find-file`: the `/` key listed 10,000
  entries, sorted and folded them on the editor's thread: 6.7 to 9.3 ms at p50 (`cmd`
  above). Now the first 1,000 there, the rest on a thread (decision 0116): 2.0 to 2.3 ms.
  The other keys of the prompt (filters over 10,000 candidates, marginalia's
  annotations of the rows shown) were already 0.9 to 1.8 ms at p99.
- **Typing in a 10 MB Rust file**: the syntax update before each frame spent its whole
  2 ms budget on every key (the incremental reparse takes 1.9 ms at p50 in a file of
  that size: `cargo run --release -p edom-syntax --example measure` on 200,000 lines,
  p50 1.93 ms, p99 22 ms, 505 of 1104 over the budget). Now a buffer slow to reparse
  reparses on a thread, and the budget is the frame's, not each buffer's (decision
  0117): p50 3.4 to 4.0 ms to 1.1 to 1.8 ms.
- **The Racket collection**: each fresh runtime made one collection of 20 to 36 ms in its
  first hundred or so commands (the first of an older generation, copying the init's
  data; a major collection of the 87 MB heap after `lisp/init/main.rkt` takes 21 ms:
  `racket` timing `(collect-garbage 'major)`). A word command caught by it overran the
  budget and failed `stale`. The runtime now collects once right after `ready` (decision
  0118).

**Lisp GC pauses while measuring** (µs; count, longest), before / after:

| Case | Before | After |
|---|---|---|
| lisp-command prefilled | 2, 21,419 / 2, 35,821 / 2, 30,265 / 2, 22,360 / 2, 19,462 | 1, 809 / 1, 600 / 1, 985 / 1, 730 / 1, 734 |
| advice-hooks local-hooks | 8, 20,567 / 8, 32,380 | 8, 1,323 / 8, 1,620 / 8, 1,323 |
| advice-hooks advised-native | 20, 4,855 / 20, 4,911 | 20, 5,597 / 20, 8,322 / 20, 5,869 |
| progress lisp-reporter | 5, 480 / 5, 600 | 5, 1,113 to 2,020 |
| lisp-in-loop busy (allocates for 40 ms a command) | 642 to 791, longest 6,043 to 9,069 | 570 to 712, longest 22,877 to 34,418 |

The busy case's longest pause grew: with the init's data already in the oldest
generation, the next major collection comes due during the churn rather than during
the warm-up. It is the churn's own collection, in the runtime's process; native keys in
that case stay at p50 1.0 ms. Every pause is wall-clock time on a loaded machine.

**Per command, alone** (`cargo test --release -p edom-integration --test
lisp_command_latency -- --ignored --nocapture`, load 9 to 16, 200 of each after 40 to
warm up, budget 10 s): `upcase-word` 0.33 / 0.63 ms (p50 / p99) in an empty buffer and
0.44 / 0.70 ms in 10,000 lines, `snake-case-word` (elisp-lite, s.el) 0.40 / 0.73 and
0.49 / 0.89 ms; two requests each. Before the collection after `ready` the longest of
each 400 was 21 ms; after, 1.5 ms. With edom's own init, typing and motion send the
runtime nothing (counted: `native_keys_send_the_runtime_nothing`).

**Still failing or open:**

- A Lisp command that overruns its budget loses to the next key typed (`stale`): on this
  machine under load that is a few of every 40 word commands in the bench (after: 0 to
  14 of 40 in `lisp-command`, by run). Keys are not queued behind a background command
  (protocol section 6); queueing those typed in its buffer for a while would fix it.
- `advised-native` (every key a round trip) has the widest tail of the new cases (p99
  3.8 to 7.2 ms at load 17 to 20): the round trip waits on the runtime being scheduled.
- A directory with more than 10,000 entries offers 10,000 of them (decision 0116).
- Files over 8 MB are not opened unless the limit is raised (the bench raises it).
- Not run: the windowed keystroke-to-present path (`edom-shell --bench-keys`), the
  web-page cases, and anything on an idle machine.

## 2026-11-18: startup with the compiled init cached (decision 0052; no verdict; machine loaded)

Apple M1 Pro, macOS 27, debug `edom-shell` (the Lisp runs in its own `racket` process, so
the build's profile changes only the renderer's side), `just build-lisp` done.
`EDOM_TRACE_STARTUP=1 edom-shell --invisible-window --exit-after-ms 900 --no-session
--no-ptyd --no-blocker --init-home H`, H/.edom a copy of `~/dotfiles/edom` (init.rkt,
keys.rkt, commands.rkt) without its `set-bookmark-sync` line, so that no run reached the
owner's server; with `--init-cache C` for the cached runs. Times in ms since `main`; the
window is never shown, so "first frame" is the first frame built (occluded). Load average
4 to 5 (other work on the machine); a first, quieter series gave the same picture.

| | Renderer made | Lisp ready (owner's keys bound) | First frame |
|---|---|---|---|
| No init (`--no-init`), 3 runs | 274 to 323 | 337 to 411 | 498 to 571 |
| Owner's init, before (no cache), 6 runs | 263 to 364 (median 305) | 510 to 713 (median 592) | 655 to 895 (median 745) |
| Owner's init, cold cache (compiles and keeps), 1 run | 320 | 677 | 847 |
| Owner's init, warm cache, 6 runs | 277 to 362 (median 323) | 379 to 455 (median 432) | 548 to 645 (median 605) |
| Quieter series: before / warm cache, 3 runs each | 252 to 265 | 520 to 528 / 321 to 336 | 652 to 657 / 435 to 465 |

Where the time goes before: the runtime is spawned at about 2 ms and runs beside the
renderer (fonts, GPU, styles: 250 to 300 ms). Racket alone starts in about 90 ms (`racket
-n`), with `racket/base` 120 ms, with edom's runtime modules 200 ms and with
`lisp/init/main.rkt` 240 ms (all from compiled `.zo`); with the handshake and edom's own
commands the runtime is ready at about 320 ms without an init. The owner's files were
expanded and compiled from source at every start, since only their checked sources load
(SEC-0072): about 200 ms more (expanding `keys.rkt` alone is 90 to 120 ms in Racket), all
of it on the path to the first frame, since the renderer is done first. Kept compiled, the
init costs about what running it costs (its bindings and settings): Lisp ready is within
the spread of no init, and the first frame comes about 140 to 200 ms sooner. Hashing
edom's Lisp for the cache's key (600 KB of sources and the `.dep` records) and the owner's
three files is lost in the spread. The elisp-lite libraries are not loaded at startup.
A cold cache costs what no cache did, plus writing three files (30 KB).

## 2026-11-18: matching 50,000 candidates per keystroke (decision 0049; PASS, loaded machine)

Target: well under a frame, under 5 ms in release, for one keystroke's filtering on the
editor's thread. Apple M1 Pro (8 cores), release build, load average 17 to 18 (other builds
running), run at `nice -n 19`.
`cargo test --release -p edom-core --lib -- matching::tests::filtering --nocapture`:
50,000 made-up project paths (about 40 characters each), `matching::rank` (match, score,
sort), matched on up to four threads; median of 7 runs, and the fastest.

| input | matches | median | fastest |
|---|---|---|---|
| `fndfl` | 344 | 1.21 ms | 1.13 ms |
| `src` | 21,453 | 2.92 ms | 2.59 ms |
| `main.rs` | 159 | 1.42 ms | 1.20 ms |
| `e` | 48,897 | 4.50 ms | 3.10 ms |
| `core mini` | 1,484 | 5.88 ms | 3.52 ms |
| `zzzq` | 0 | 1.50 ms | 1.06 ms |

PASS on the median for five of six inputs and on the fastest run for all; the
two-component input's median is over 5 ms on this loaded machine. On one thread (before
the threads) the same inputs took 1.7 to 10.4 ms. The project file picker matches on its
worker thread, not the editor's.

## 2026-11-17: tier 1 Elisp packages (C-14; no verdict; machine heavily loaded)

Not the latency bench: no Lisp work happens per frame or per key, only per command.
Apple M1 Pro, Racket 9.3 CS, load average 16 to 25 (other builds running), run at
`nice -n 19`; the day's build plus the bench tool (first tables), then with the text
window below.
`racket lisp/elisp-lite/tools/bench-packages.rkt --runs 2000`.

Loading each library as a guarded package, in dependency order, in one process (time
includes reading it again for the check of C-16; memory is what stays after a major GC):

| library | load and check | retained | commands | refused |
|---|---|---|---|---|
| dash.el 2.19.1 | 25.5 ms | 1658 KiB | 1 | 2 (font-lock, Info) |
| s.el 1.13.0 | 10.0 ms | 338 KiB | 0 | 0 |
| f.el 0.21.0 | 6.0 ms | 254 KiB | 0 | 0 |
| ht.el 2.3 | 3.3 ms | 75 KiB | 0 | 0 |
| string-inflection 1.0.16 | 2.7 ms | 59 KiB | 12 | 0 |
| move-text 2.0.10 | 2.8 ms | 90 KiB | 8 | 0 |

All six: 2.4 MiB retained, about 50 ms. Through the runtime with all six as `--package`
files, the runtime was ready 293 ms after connecting, init files included.

A command against an in-process string buffer (no protocol), 2000 calls each:

| command | median | p99 | buffer operations |
|---|---|---|---|
| string-inflection-underscore | 49 µs | 661 µs | 77 |
| string-inflection-all-cycle | 47 µs | 854 µs | 85 |
| move-text-down (20 lines) | 59 µs | 796 µs | 124 |
| move-text-up (20 lines) | 50 µs | 892 µs | 110 |

The same commands through the protocol: the runtime as a subprocess, the mock core
(`lisp/runtime/mock-core.rkt`) on a Unix socket, 500 invokes each, invoke to done; with
two commands from `lisp/init` for comparison:

| command | median | p99 | requests per invoke |
|---|---|---|---|
| upcase-word (control Lisp) | 1.2 ms | 4.5 ms | 2 |
| snake-case-word (elisp-lite, s.el) | 8.7 ms | 24.8 ms | 29 |
| string-inflection-underscore | 8.7 ms | 30.0 ms | 32 |
| string-inflection-all-cycle | 9.9 ms | 29.3 ms | 36 |
| move-text-down | 11.2 ms | 30.3 ms | 55 |
| move-text-up | 9.2 ms | 17.3 ms | 53 |

The cost is the round trips: about 0.25 to 0.3 ms per request on this loaded machine
against the Racket mock (experiment G measured about 50 µs per round trip on a quieter
one), and elisp-lite's line and word primitives asked for one character at a time.

Then `char-after` was served from a window of 4096 characters fetched with one query and
dropped at elisp-lite's own next edit (`buffer.rkt`; the runtime already assumes nothing
else edits the buffer while a command runs). Same bench, rerun at once, with this
worktree's `cargo` build running too (load average 24 to 29), so the times are noisier;
the request counts are exact:

| command | requests before | requests after | median after | p99 after |
|---|---|---|---|---|
| upcase-word (control Lisp) | 2 | 2 | 1.4 ms | 11.9 ms |
| snake-case-word | 29 | 4 | 5.8 ms | 21.8 ms |
| string-inflection-underscore | 32 | 6 | 6.5 ms | 22.3 ms |
| string-inflection-all-cycle | 36 | 6 | 4.8 ms | 14.3 ms |
| move-text-down | 55 | 17 | 10.3 ms | 43.5 ms |
| move-text-up | 53 | 13 | 9.7 ms | 31.7 ms |

In process the buffer operations fell from 77 to 51 (underscore) and 124 to 86
(move-text-down); the median stayed 42 to 51 µs. move-text's remaining requests are
`line-number-at-pos` (it reads the text up to the position) and searches (whole text).
None of this runs per frame; the time per command is the protocol's, not Elisp's. Not
rerun on an idle machine.

## 2026-11-17: bookmark sync with floccus, 2,000 bookmarks a side (WV-0055; no verdict)

Not the latency bench. Apple M1 Pro, 16 GiB, macOS 27; load average about 4 to 10
(other builds). Release build, `cargo test --release -p edom-core --test bookmark_sync --
--ignored --nocapture` (`measure_a_sync_of_two_thousand_bookmarks`): 2,000 bookmarks in
edom and 2,000 others in the server's file, in a folder; the test's WebDAV server on
127.0.0.1, the bookmark file in memory (`MemFs`). Wall time from asking to the result
applied; "editor thread" is what ran on the editor's thread.

| | plain | encrypted |
|---|---|---|
| first sync, 4,000 bookmarks after it (file 387 KB / 516 KB) | 36 ms | 91 ms |
| editor thread: copy of the bookmarks / apply of 2,000 adds | 0.55 ms / 3.3 ms | 0.48 ms / 3.2 ms |
| nothing changed (one `GET`, no lock) | 14 ms | 13 ms |
| one added here (lock, `GET`, `PUT`, unlock) | 26 ms | 76 ms |
| editor thread for that: copy / apply | 1.1 ms / 0.16 ms | 1.2 ms / 0.14 ms |

The encrypted cost over the plain is PBKDF2's 250,000 iterations, once to read and once
to write (about 25 ms each). The apply's 3.3 ms is mostly writing the 4,000-bookmark
file, which every bookmark change does (`save_bookmarks`); it happens once, on the first
sync that brings 2,000; before this entry's fix it was 9.9 ms (names were made unique by
a scan per bookmark). The network, the Keychain, the crypto and the merge are on the
sync's thread.

## 2026-11-17: a password manager's extension in a login page (WV-0046; no verdict; machine heavily loaded)

Not the latency bench. Apple M1 Pro, 8 cores, 16 GiB, macOS 27.0.1. Load average 40 to
170 throughout (other builds running), so times are upper bounds and only the counts
are firm. The extension is the test's (`AUTOFILL_EXTENSION` in `shell/tests/web.rs`),
modelled on a password manager's scripts; the password manager itself was not run.

**Why its frames and passkey failed (the cause).** An extension frame
(`webkit-extension://<uuid>/webui.html`) in a page shown as `https://bank.example.com/`,
in a plain WebKit program with the extension loaded:

| rule list | frame |
|---|---|
| none | loads |
| SEC-0070's list before | blocked |
| the list after (only `http(s)`, `ws(s)`) | loads |
| before, page on 127.0.0.1 | loads |

In edom, `a_password_managers_frames_and_passkey_work_on_a_public_page`: before, the
dropdown frame never loaded in 8 s; after, the dropdown frame, the passkey confirmation
frame and the confirmation window all work and the page gets its credential.

**What typing costs** (`just measure-web`, `measurements_with_an_autofill_extension`,
release; 40 keys through the editor every 50 ms, then 40 characters by script every
50 ms, into the email field of `login.html`):

| | without the extension | with it |
|---|---:|---:|
| key-to-handled p50 / p99 | 0.21 / 0.36 ms | 0.21 / 2.1 ms |
| key-to-present p50 / p99 | 1.27 / 1.65 ms | 1.23 / 3.5 ms |
| page time per typed character, mean (1 ms clock) | 0.3 ms | 0.7 ms |
| mirror messages while typing 80 characters | 0 | 0 (1 for the frame's paragraph) |
| mirror script time in the page, total | 8 ms (first snapshot) | 1 ms |
| messages to the editor, whole run | 5 (683 bytes) | 8 (1,753 bytes) |

- **Verdict:** the mirror, the key path and edom's per-key work cost nothing measurable
  with the extension: password-manager-like attribute and style changes are not mirrored.
- **Extension messages** (content script to background and back, one per character):
  in edom with the window in the background, as tests run it, five of six runs answered
  0 to 36 of 40 to 80 within 6 to 30 s (one answered 57 of 58, up to 10 s each); in the
  plain host with a regular activation policy, also in the
  background, 0 of 80. A plain host with the `prohibited` policy answered all 80, 2.9 s on
  average under this load (1 to 50 ms each when idle). WebKit throttles an inactive
  application's extension background alike in both hosts; the foreground case could not
  be measured without taking the keyboard.

## 2026-11-17: line numbers (EN-0018; no verdict, machine heavily loaded)

Apple M1 Pro, release `perf_bench`, `PERF_DETAIL=1`, 600 keys a case, 2400x1800 at scale
2. Load average 100 to 250 throughout (many builds on the machine), so p99s are noise; the
runs alternated off, relative, off, relative. Scene build p50 (ms), the part line numbers
add to (one cached glyph fragment a row shown, the labels shaped once):

| case | off (1) | relative (1) | off (2) | relative (2) |
|---|---:|---:|---:|---:|
| plain buffer: typing | 0.327 | 0.167 | 0.160 | 0.377 |
| plain buffer: j/k | 0.233 | 0.101 | 0.108 | 0.310 |
| Rust file: typing a comment | 0.582 | 0.513 | 0.506 | 0.769 |
| Rust file: j/k | 0.311 | 0.343 | 0.372 | 0.395 |

The two quietest neighbouring runs (off 2, relative 1) differ by under 0.03 ms in every
case; the others follow the load. Lines shaped per key frame: p50 0, max 1 to 2 with or
without numbers (a j/k in relative mode shapes no label after the first frames). A
separate round of `plain rust prose` with off, `t`, `relative` and `visual` gave total
p50s within each other's spread (4 to 17 ms totals, all load). To be measured again on a
quiet machine.

## 2026-11-17: startup with the owner's init in ~/.edom (decision 0035; no verdict; machine heavily loaded)

Apple M1 Pro, release `startup_bench` (headless: the runtime, then the renderer, then two
frames offscreen, one after the other; in the app the runtime overlaps the renderer).
Load average about 90 (several builds running), so the numbers are rough. Seven runs
each, interleaved, with edom's Lisp only and with `--init-home` pointing at a copy of
`~/dotfiles/edom` (init.rkt, keys.rkt, commands.rkt: 190 bindings, 25 labels, 5
commands, 5 settings). Medians, ms since `main`; the first pair (cold) left out:

| | Lisp ready (owner's keys bound) | First frame done |
|---|---|---|
| no init | 236 | 404 |
| owner's init | 426 | 590 |

The init costs about 190 ms before the runtime says ready, all on the path to the first
frame in the app (the renderer, about 140 ms here, now finishes before the runtime). Of
that, expanding `keys.rkt` from source is about 110 to 150 ms (timed in Racket alone; the
owner's files are never compiled, since edom checks and loads only their sources), the
rest the bindings' replies and the settings. Writing the configuration macros with
`syntax-case` instead of `syntax-parse` made no difference measurable here. `reload-init`
(debug build, `owner_config.rs`): 0.4 s. A compiled cache of the init, checked and sealed
as the sources are, would take most of the 190 ms back (not done).

## 2026-11-17: fonts and themes (decisions 0032, 0033; PASS for the keystroke bench; the rest no verdict; machine loaded)

Apple M1 Pro, 8 cores, 16 GiB, macOS 27.0.1, release builds. Load average 8 to 13
throughout (other work on the machine), so before and after were run interleaved:
`perf_bench` of the build before this work ("base") and of this branch
("new": JuliaMono 14 pt, `edom-light`, italic constructs on), and this branch with
`PERF_FONT=Menlo` and with `PERF_THEME=abyss` (a theme with a stylesheet, a glowing
cursor and shadows), three rounds of the four, medians over the rounds of each case's
p50s and p99s. CPU is key, pump, scene and submission; GPU is vello's passes.

| case | base: cpu p50 / p99, gpu p50 | new: cpu p50 / p99, gpu p50 | menlo: cpu p50 / p99, gpu p50 | abyss: cpu p50 / p99, gpu p50 |
|---|---:|---:|---:|---:|
| plain buffer: typing | 0.47 / 0.74, 2.58 | 0.43 / 0.69, 2.71 | 0.48 / 0.75, 2.76 | 0.39 / 0.75, 1.94 |
| plain buffer: j/k | 0.49 / 0.72, 2.96 | 0.48 / 0.71, 2.64 | 0.50 / 0.70, 2.97 | 0.47 / 0.70, 2.21 |
| 50,000 lines: typing | 0.98 / 1.21, 4.07 | 1.02 / 1.26, 4.22 | 0.97 / 1.25, 4.67 | 1.02 / 1.25, 4.94 |
| 50,000 lines: j/k | 0.95 / 1.23, 4.40 | 1.02 / 1.28, 4.42 | 0.96 / 1.21, 3.62 | 0.98 / 1.17, 4.90 |
| Rust file, full mode line: typing a comment | 1.79 / 2.15, 3.62 | 1.87 / 2.16, 3.57 | 1.81 / 2.13, 3.62 | 1.86 / 2.19, 3.53 |
| Rust file, full mode line: j/k | 1.24 / 1.48, 3.76 | 1.28 / 1.78, 3.97 | 1.25 / 1.50, 3.67 | 1.29 / 1.60, 3.90 |
| prose, visual-line-mode: typing | 1.60 / 4.34, 4.85 | 1.60 / 4.38, 5.05 | 1.67 / 4.37, 4.76 | 1.69 / 4.43, 5.39 |
| prose, visual-line-mode: j/k | 1.76 / 2.20, 4.92 | 1.84 / 2.24, 5.12 | 1.80 / 2.17, 4.92 | 1.89 / 2.40, 5.48 |
| 4 windows: typing | 2.33 / 3.35, 4.97 | 2.49 / 3.95, 5.18 | 2.43 / 3.81, 4.99 | 2.57 / 4.03, 5.28 |
| 4 windows: j/k | 1.72 / 2.02, 4.83 | 1.83 / 2.15, 5.02 | 1.77 / 2.08, 4.83 | 1.82 / 2.14, 5.11 |
| 8 windows: typing | 3.00 / 3.82, 5.33 | 3.26 / 4.74, 5.63 | 3.12 / 4.54, 5.33 | 3.24 / 4.52, 5.70 |
| 8 windows: j/k | 2.65 / 2.99, 5.38 | 2.80 / 3.20, 5.65 | 2.69 / 2.96, 5.41 | 2.76 / 3.14, 5.72 |
| which-key: the panel shown | 1.49 / 1.90, 4.02 | 1.55 / 1.89, 4.12 | 1.51 / 1.80, 3.01 | 1.62 / 1.96, 4.27 |
| which-key: ESC, the panel gone | 0.90 / 1.27, 3.76 | 0.91 / 1.29, 3.90 | 0.90 / 1.05, 2.89 | 0.94 / 1.22, 3.99 |
| picker, 10,000 files: SPC SPC | 0.62 / 0.84, 2.90 | 0.54 / 1.04, 2.91 | 0.64 / 0.86, 2.91 | 0.60 / 0.95, 3.13 |
| picker, 10,000 files: typing a filter | 0.46 / 0.73, 2.74 | 0.45 / 0.72, 2.87 | 0.46 / 0.75, 2.91 | 0.46 / 0.75, 3.05 |
| a frame with nothing changed (expose) | 0.78 / 1.03, 3.79 | 0.79 / 1.03, 3.36 | 0.69 / 1.01, 3.27 | 0.77 / 1.02, 3.00 |

- **Verdict:** no case moved past its noise except more windows: typing in one of 8 windows
  of Rust is 0.26 ms more CPU at p50 (3.00 to 3.26) and 0.9 ms at p99, about half of it
  JuliaMono's glyphs (Menlo on this branch: 3.12) and the rest the italic and bold shaping
  of comments and keywords on lines that change. GPU time is within the noise for every
  case (the machine's GPU was shared). A theme with a stylesheet, a glowing cursor and
  shadows (`abyss`) costs no more than `edom-light`. Everything stays well inside the 8 ms
  keystroke budget.
- **Keystroke bench** (`edom-bench --keys 1000 --require-lisp`, from `just bench-all`
  after the change): **PASS**, keystroke-to-submit p99 1.04 ms with Lisp in the loop.
- **Startup** (`startup_bench`, after): Lisp ready 188 to 193 ms, renderer 112 to 113 ms
  after it (fonts included: JuliaMono's files are read instead of Menlo's), first frame
  done 321 to 326 ms; without Lisp the renderer 106 ms, first frame 129 ms. Before (same
  bench, earlier, load similar): renderer 109 to 126 ms, first frame 334 to 390 ms.
- **Terminal and wrap benches** (after) ran under load 9 to 13 with no baseline at the same
  time; they show nothing the change could cost (the grid pass does not read the theme
  per frame).

## 2026-11-16: a performance pass, everyday cases (PASS for the keystroke bench; the rest no verdict; machine loaded)

Apple M1 Pro, 8 cores, 16 GiB, macOS 27.0.1, rustc 1.99.1, Racket 9.3 CS, release builds
(`CARGO_PROFILE_RELEASE_DEBUG=0`). Other builds ran throughout: load average 10 to
16 for the numbers below unless stated (it was 33 to 49 in the first hour, whose numbers are
not used). How to run each: docs/performance.md. Decisions EN-0010 to EN-0016.

**Startup to the first frame** (`just measure-startup`): the window started with a script
that quits, `EDOM_TRACE_STARTUP=1`, four runs in a row, the first after a build. The
window is not activated and macOS reports it occluded, so the first frame is built and not
presented; presenting adds the acquire and blit of one frame. Old order rebuilt and run
right before the new one, same load.

| phase (ms since `main`) | with Lisp, before | with Lisp, after | without Lisp, after |
|---|---:|---:|---:|
| Lisp ready | 188 to 263 | 193 to 203 | |
| renderer made (fonts 85 to 110, GPU and vello 25, Stylo 1) | 287 to 385 | 101 to 106 | 97 to 101 |
| window created | 365 to 466 | 267 to 280 | 171 to 176 |
| first frame built, first run | 484 | 282 | 185 |
| first frame built, runs 2 to 4 | 379 to 384 | 281 to 293 | 184 to 189 |

After merging main's security work (SEC-0069..0077: the init file checked before the
runtime gets it, package names set before the handshake), load 7 to 15: first frame built
with Lisp 274 to 297 ms over four runs; headless (`startup_bench`, the two phases one after
the other by design) Lisp ready 174 to 176 ms and the renderer 96 to 98 ms after it.

Racket now sets the pace: `racket -l racket/base` alone is 80 ms, the libraries the
runtime requires (`racket/unix-socket`, `racket/async-channel`, contracts) about 80 ms
more, the runtime module 90 ms, s.el and dash.el 50 ms. A truly cold start (after a reboot)
was not measured. Session restore of 20 files in 2 workspaces (2,922 bytes): median 1.2
ms. Web host, cookies, extensions, the blocker, the helia prefetch and the Keychain are off
the path to the first frame (threads, or not in a scripted run; the Keychain is never read
by one).

**Idle CPU** (`measure_idle_cpu`): the window left alone for 10 s more, `--exit-after-ms`
13,000 against 3,000: within noise of 0 (-0.2 % and -0.3 % of a core), empty without Lisp
and with a Rust file and Lisp. `sample` of an idle window: every thread blocked (read,
accept, condition wait, the event loop), nothing polling. The Racket process was not
measured.

**Everyday cases** (`perf_bench`, no window, 2400x1800 at scale 2, a frame built, submitted
and waited for after each key, no readback; 400 keys a case). Before is the previous build's
`syntax.rs` and `spell.rs`, after is this branch; two alternating runs of each, means of
the two, ms. The GPU was busier in this run than in the targeted ones below, so totals are
higher for both builds; differences of 10 % in cases nothing touched are noise.

| case | key p99 before / after | CPU p50 before / after | CPU p99 before / after | total p50 before / after | total p99 before / after |
|---|---:|---:|---:|---:|---:|
| plain buffer: typing | 0.041 / 0.025 | 0.490 / 0.467 | 0.948 / 0.699 | 3.28 / 3.10 | 5.16 / 3.81 |
| 50,000 lines: typing | 0.027 / 0.029 | 0.838 / 0.836 | 1.244 / 1.290 | 5.25 / 5.46 | 7.01 / 6.56 |
| 50,000 lines: j/k | 0.026 / 0.026 | 0.834 / 0.841 | 1.220 / 1.217 | 5.42 / 5.54 | 6.64 / 6.90 |
| Rust file, tree-sitter, diagnostics, spell, crumbs, vc: typing a comment | 0.450 / 0.399 | 1.456 / 1.491 | 2.023 / 2.011 | 5.39 / 5.42 | 7.47 / 6.61 |
| Rust file, same: j/k | 0.333 / 0.140 | 1.204 / 0.906 | 1.735 / 1.261 | 5.13 / 4.80 | 7.81 / 6.58 |
| prose, 4,000 Markdown blocks, visual-line-mode: typing | 5.986 / 0.071 | 1.668 / 1.430 | 10.843 / 4.421 | 6.09 / 6.24 | 15.76 / 9.95 |
| prose, same: j/k | 0.038 / 0.041 | 2.277 / 1.510 | 2.703 / 2.272 | 7.39 / 6.47 | 10.84 / 10.02 |
| 4 windows of Rust: typing | 0.044 / 0.045 | 2.140 / 1.950 | 3.229 / 3.034 | 7.18 / 6.92 | 8.97 / 9.25 |
| 8 windows of Rust: typing | 0.045 / 0.055 | 2.752 / 2.601 | 3.854 / 3.821 | 8.06 / 7.97 | 9.45 / 10.08 |
| 8 windows of Rust: j/k | 0.036 / 0.036 | 2.460 / 2.296 | 2.782 / 2.869 | 7.76 / 7.66 | 9.44 / 11.01 |
| which-key: the panel shown | 0.143 / 0.121 | 1.514 / 1.359 | 1.818 / 1.781 | 5.57 / 5.45 | 6.92 / 7.49 |
| picker, 10,000 files: `SPC SPC` | 0.760 / 0.096 | 0.602 / 0.658 | 1.427 / 0.887 | 3.50 / 3.54 | 5.70 / 7.09 |
| picker, 10,000 files: typing a filter | 0.028 / 0.033 | 0.440 / 0.541 | 0.713 / 0.752 | 3.32 / 3.43 | 4.11 / 4.77 |
| a frame with nothing changed (expose) | 0.085 / 0.091 | 0.726 / 0.656 | 0.970 / 1.046 | 4.40 / 4.51 | 7.06 / 7.26 |

Left out, all within noise: plain j/k (CPU p50 0.429 / 0.477), 4 windows j/k (1.780 /
1.542), which-key ESC (0.920 / 0.777).

The targeted runs, alternating, load 12 to 16, with `PERF_DETAIL=1` (the key, the pump,
the scene, the submission):

| | before | after |
|---|---:|---:|
| Rust file, j/k: pump p50 | 0.277 ms | 0.056 ms (EN-0011) |
| Rust file, j/k: scene p50 | 0.264 ms | 0.116 to 0.131 ms (EN-0011) |
| Rust file, typing: pump p50 | 0.275 ms | 0.234 ms (EN-0013) |
| prose, typing: pump p99 | 6.0 ms (a 4,000-block tree freed) | 0.03 ms (EN-0015) |
| prose, typing: scene p50 | 1.02 ms (crumbs scanned every block twice) | 0.70 to 0.80 ms (EN-0014) |

Where a frame's CPU goes (sampled with `sample`): in a plain buffer 0.3 to 0.5 ms, nearly
all vello (encoding, resolving glyph runs, wgpu's buffer writes and command encoding);
with eight windows of highlighted code, submission 1.5 ms of 2.4, most of it vello setting
up a font's outlines once per glyph run (a run per colour change; EN-0012). GPU time is 1.3
to 2.5 ms at 2400x1800 when the GPU is free, more with more glyphs on screen (prose 4 to 5
ms): vello draws every glyph as a path each frame.

**Memory:** `perf_bench session` under `/usr/bin/time -l` (69 Rust files of `core/src`
and `engine/src`, 4 windows, a terminal that printed 100,000 lines, 4,192 keys typed and
scrolled in 8 files): maximum resident set 118 MB, peak footprint 300 MB (with the GPU's
buffers). Not an hour of use; nothing was changed for memory.

**Other benches, after** (no change expected; for the record, load 12 to 15):
`scroll_bench 3`, 3440x2112: text CPU p50 / p99 0.81 / 1.12 ms, GPU 4.47 / 7.25 ms; terminal
scrollback CPU 0.50 / 0.90, GPU 3.46 / 6.01. `terminal_bench`: grid pass, one row changed,
CPU 0.52 / 1.00, GPU 2.96 / 5.56. `wrap_bench 50000`: wrapped, typing mid-line key p99
0.052 ms, scene p99 0.344 ms; a border dragged, CPU p99 2.76 ms.

**The keystroke bench** (`edom-bench --keys 1000 --warmup 100 --require-lisp`, 2560x1600,
load 14.7): **PASS**, keystroke-to-submit p99 under 8 ms in 9 of 9 cases. p50 / p99 in ms:
native-typing empty 0.77 / 1.02, prefilled 1.22 / 1.53; lisp-command empty 0.81 / 2.19,
prefilled 1.31 / 2.87; lisp-in-loop idle 0.69 / 0.95, busy 0.77 / 4.93; fake-peer 0 ms 0.84
/ 1.05, 1 ms 0.77 / 2.09.

Not measured here: a terminal under heavy output in the window, a web page with a large
mirror (`just measure-web` opens WebKit), keystroke-to-present in the window (scripted
windows are occluded), and a real display's frame pacing.

## 2026-11-16: `SPC r f`, the helia entry picker (PASS: visible in under 100 ms)

Apple M1 Pro, macOS 27.0.1, other builds running (not idle). Target: the picker visible in
under 100 ms for about 1,000 entries, nothing on the editor's thread that grows with the notes
(HEL-0011).

**helia itself**, on the owner's notes (4,510 entries; `entries.list` is 893 kB of JSON), read
only: the running `helia daemon` answers `entries.list` in 64 to 97 ms on a warm connection and
in 0.65 to 1.13 s for the first request after a rebuild, which waits for the project lock. The
CLI fallback (`helia --no-daemon query ... --json` on a copy of the notes) takes 2.95 to 3.06 s
each time.

**edom**, `cargo test -p edom-core --test helia measure_the_entry_picker -- --ignored
--nocapture`, debug build (`CARGO_PROFILE_DEV_DEBUG=0`), a fake daemon in the test answering
`entries.list` after `EDOM_HELIA_BENCH_DELAY_MS`. "Visible" is from the key to the prompt on
screen with candidates (before) or with the kept candidates or "Entry (loading)" (after);
"editor thread" is the time spent in `poll_background` until the candidates were in; "key" is
the slowest of six keys typed into the open picker. Three rounds each; the ranges are over them.

| case | before: visible | before: editor thread | after: visible, first | after: visible, again | after: editor thread | key, after |
|---|---:|---:|---:|---:|---:|---:|
| 1,000 synthetic entries, no delay | 21.6 to 24.6 ms | 3.5 to 5.0 ms | 0.4 ms (filled at 19.7 ms) | 0.5 ms | 0.4 ms, then 0 | 0.23 ms |
| 4,500 synthetic entries, no delay | 99.5 to 108.5 ms | 13.2 to 20.3 ms | 0.5 ms (filled at 76.9 ms) | 1.1 ms | 1.5 ms, then 0 | 0.95 ms |
| 4,500 synthetic, daemon takes 300 ms | 388 to 456 ms | 23.8 to 28.6 ms | 0.5 ms (filled at 380 ms) | 1.2 ms | 3.9 ms, then 0 | 0.96 ms |
| the owner's 4,510 entries, no delay | 95 to 100 ms | 10.3 to 12.2 ms | 0.5 ms (filled at 97.9 ms) | 1.1 ms | 1.4 ms, then 0 | 3.5 ms |

Before, every `SPC r f` waited for the whole list (with the CLI, 3 s each time). After, the
picker opens at once; the second and later ones open on the kept list with nothing fetched
while the daemon subscription holds, and a rebuild fetches it again in the background.
Release builds are faster; these are debug numbers both ways.

## 2026-11-16: rows counted lazily, a border dragged across a wrapped file (EN-0008; machine loaded)

`cargo run --release -p petra --example wrap_bench -- 50000` (`CARGO_PROFILE_RELEASE_DEBUG=0`),
Apple M1 Pro, macOS 27, the same file and frame as the entry below. New case: the window split
side by side, both showing the middle of the file wrapped, and the border between them moved
6 px a frame (about a column at scale 2) for 80 frames through `Engine::border_press` and
`pointer_at`; per frame the move and the frame's CPU (the GPU's wait and the readback left
out), and the lines whose rows were counted (`wrap::lines_counted`). Before: every line
counted at each new width (EN-0007). After: lengths once, then only the lines asked for. Load
average 60 during the run before, 20 to 30 during the run after; the before run's `.txt`
file was also in visual-fill-column-mode (width 90), which changes nothing in the drag (each
window is narrower than 90) but made its "width 141 to 134" row a no-op, so that row's before
is the entry below.

| | before | after |
|---|---|---|
| a border dragged, 80 frames: move and draw (CPU) p50 / p99 / max | 3.18 / 214.8 / 243.0 ms | 1.91 / 3.12 / 3.33 ms |
| ... lines counted a frame, p50 / max | 0 / 200,404 | 0 / 44 |
| a change of width, 141 to 134 columns | 47.0 ms (entry below) | 0.27 ms |
| first two frames (wrapped) | 174.7 ms | 47.9 ms |
| typing mid-line, 600 keys: key p99; total p99 | 0.327; 21.6 ms | 0.048; 8.9 ms |
| `j`, 300 keys: key p99; total p99 | 0.190; 17.0 ms | 0.032; 10.4 ms |

Before, the frames where a window reached a new width counted both windows' 50,000 lines
(four widths in the cache, so 200,404 at most in one frame) and took a fifth of a second; the
frames in between cost nothing. After, a new width costs a pass over 50,000 lengths (0.27 ms)
and the rows of the lines drawn; the worst frame of the drag is 3.3 ms of CPU. The keystroke
rows are within the noise of a machine whose load fell by half between the runs.

## 2026-11-16: `visual-line-mode` in a 50,000-line file (no verdict; machine heavily loaded)

`cargo run --release -p petra --example wrap_bench -- 50000` (`CARGO_PROFILE_RELEASE_DEBUG=0`),
Apple M1 Pro, macOS 27, load average 18 to 32 (other builds running). A generated text file of
50,000 lines of prose (a third empty, the rest 0 to 400 characters; 6.8 MB), frame 1200x900
at scale 2 (141 columns, 52 rows), evil on, no window. Per key: the key, the scene (CPU) and key
+ scene + submit + GPU (no readback). EN-0007.

| | wrapped (81,788 rows) | not wrapped |
|---|---|---|
| first two frames (wrapped: counts every line's rows once) | 87.6 ms | 41.1 ms |
| a change of width, 141 to 134 columns (every line counted again) | 47.0 ms | 0.003 ms |
| typing mid-line, 600 keys: key p50 / p99 | 0.032 / 0.049 ms | 0.016 / 0.032 ms |
| ... scene p50 / p99 | 0.209 / 0.335 ms | 0.336 / 0.544 ms |
| ... total p50 / p99 | 4.07 / 7.22 ms | 4.41 / 7.53 ms |
| typing line breaks at line 100 (rows after them summed again): key p50 / p99 / max | 0.027 / 0.389 / 1.29 ms | 0.014 / 0.020 / 0.027 ms |
| ... total p50 / p99 | 2.94 / 5.59 ms | 2.36 / 7.06 ms |
| `j`, 300 keys: key p50 / p99; total p50 / p99 | 0.019 / 0.039; 3.98 / 8.73 ms | 0.012 / 0.021; 4.66 / 8.52 ms |
| `G` and `gg`, 60 keys: scene p99; total p99 | 1.06; 5.01 ms | 0.51; 5.71 ms |

A keystroke costs what it did without wrapping, within the noise of a loaded machine: the
rows are counted once per width and an edit recounts its own lines. The dear cases are
one-off: turning the mode on (or the first frame) and every change of the window's width
count all 50,000 lines (47 to 88 ms here, under load). A border dragged across a window on
such a file pays that at each new width; not measured in the app.

## 2026-11-16: trackpad scrolling, frame by frame (no verdict; machine loaded)

`cargo run --release -p petra --example scroll_bench -- 3` (`CARGO_PROFILE_RELEASE_DEBUG=0`),
offscreen, Apple M1 Pro, Metal, 3440x2112 at scale 2 (line and cell 33 px), load average 9 to
10 from other builds. A fling is 124 wheel events as macOS sends them at 120 Hz: the finger
speeding up from 4 to 48 px an event, 12 events at 50, then 100 of momentum decaying by 4% an
event; three flings each way. A frame is drawn after each event that moved anything. CPU is
`wheel_at` plus the scene build and submission; GPU is the wait after it. "Distance from the
fingers" is how far the view shown is from where the deltas put it, after each event (EN-0006).

**Before** (the previous build: pixels added up, scrolled in whole lines):

| case | events | events that moved the view | CPU p50 ms | CPU p99 ms | GPU p50 ms | GPU p99 ms | mean distance from the fingers px | max distance px | largest step px |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| text buffer (`engine/src/view.rs`, Rust, highlighted) | 744 | 324 | 0.84 | 1.26 | 2.34 | 3.87 | 21.6 | 44.0 | 66 |
| terminal scrollback (`seq 1 6000` in `/bin/sh`) | 744 | 324 | 0.63 | 1.12 | 2.13 | 3.56 | 21.6 | 44.0 | 66 |

Fewer than half the events moved the view; those that did moved it by a line or two (33 or 66
px), and the view trailed the fingers by up to a line and a third. The frames cost well under the
8.3 ms of a 120 Hz refresh: the stutter was the quantisation.

**After** (EN-0006 stages 1 and 2: views scrolled by pixels; load average 5, three runs, the
second shown):

| case | events | events that moved the view | CPU p50 ms | CPU p99 ms | GPU p50 ms | GPU p99 ms | mean distance from the fingers px | max distance px | largest step px |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| text buffer (`engine/src/view.rs`, Rust, highlighted) | 744 | 744 | 0.62 | 1.22 | 2.43 | 5.30 | 0.0 | 0.0 | 50 |
| terminal scrollback (`seq 1 6000` in `/bin/sh`) | 744 | 744 | 0.32 | 0.70 | 2.04 | 2.21 | 0.0 | 0.0 | 50 |

Every event moves the view by exactly its delta (the largest step is the fling's largest
delta). Over the three runs the text case's CPU p99 was 0.90 to 1.22 ms and its GPU p99 2.8 to
5.3 ms (one run at load 36: GPU p50 2.58, p99 4.13); GPU p50 stayed at 2.4 ms, as before. The
terminal's CPU fell (0.63 to 0.32 ms at p50): a pixel step inside a line only changes the grid
pass's uniform, and crossing a line turns its row ring. Three times as many frames are drawn per
fling (one per event, where before one per line crossed), each well inside a 120 Hz refresh, so
EN-0006's stage 3 (cached layers) was not built. Not measured here: the window path (vsync while
the trackpad scrolls) and frames per second on a real display; keystroke-to-pixel latency was not
re-benched (the key path is unchanged but for glides, which start a frame in).

## 2026-11-15: what the completion popup costs a frame (no verdict; machine loaded)

The popup at point (`docs/design/decisions/lsp.md`, LSP-0008): `cargo test --release -p petra
--lib measure_the_popup -- --ignored --nocapture`. M1 Pro, 8 cores, macOS 27.0.1, load
average about 50 (other builds). `View::build` alone (scene building on the CPU,
no GPU work), one window 2000x1200 at scale 2 on a 10,000-line buffer, 2,000 frames each;
with the popup, ten of 30 rows with kind, label and annotation, and the selection moved
every frame (so the popup is repainted and scrolls).

| Run | without popup p50 / p99 | with popup p50 / p99 |
|---|---:|---:|
| 1 | 34.6 / 114.3 µs | 59.7 / 214.5 µs |
| 2 | 40.7 / 147.9 µs | 66.1 / 218.0 µs |

About 25 µs at p50 per frame while a popup is up, nothing otherwise; showing it and moving
through it restyle nothing, build no box and lay out nothing
(`showing_and_moving_through_the_popup_restyles_and_lays_out_nothing`), and the strings it
shows are shaped once and then come from the line cache. The extra GPU work (about 40
small fills, clip layers and glyph runs) was not timed separately.

## 2026-11-15, syntax highlighting: what tree-sitter costs per keystroke (no verdict; machine extremely loaded)

What highlighting adds to a keystroke in a 5,078-line Rust file (`core/src/editor.rs`
followed by `engine/src/view.rs`, 193,588 bytes), for `docs/design/decisions/syntax.md`. M1 Pro,
8 cores, macOS 27.0.1, release builds, tree-sitter 0.25.10, `tree-sitter-rust` 0.24.2. **The
machine was shared with other builds: load average 97 to 175 throughout** (eight
cores), so every figure is an upper bound and the tails mostly measure waiting for a core.
No verdict against the 8 ms target: the run without highlighting misses it by itself under
this load (its p50 is 9.6 ms, nearly all GPU).

**The syntax crate alone** (`cargo run --release -p edom-syntax --example measure`): 1,104
keystrokes typed one character at a time in the middle of the file and then deleted again;
"edit" is the `InputEdit` plus the incremental reparse within the 2 ms budget (and, for the
15 that went over, the wait for the parse thread too); "highlights" is the query over the
60 lines around the edit.

| What | p50 | p99 | max |
|---|---:|---:|---:|
| first parse with the query compiled on the same thread | 81.7 ms | | |
| full parse, query already compiled (5 runs) | 39.6 ms | 41.3 ms | 41.3 ms |
| keystroke: edit and incremental reparse | 0.75 ms | 4.43 ms | 5.02 ms |
| keystroke: highlights of 60 visible lines | 0.58 ms | 0.86 ms | 0.99 ms |
| `/*` typed at the top of the file and removed (the whole tree changes, unbudgeted) | 28.9 ms | 29.7 ms | 29.7 ms |

15 of 1,104 reparses went over the 2 ms budget and would have gone to the parse thread. The
first parse of a file and anything like `/*` at the top are far over any frame budget, which
is why they go to a thread (SYN-0002) and the window shows the old colours meanwhile.

**Through the engine** (`cargo run --release -p petra --example syntax_keys`): 600 keys
typed into the middle of the same file in a 2400x1800 frame at scale 2, a frame drawn after
each, readback left out; the same with the buffer not highlighted. Two runs; the second:

| Per key | Highlighted p50 | p99 | Plain p50 | p99 |
|---|---:|---:|---:|---:|
| key handling | 0.06 ms | 0.24 ms | 0.03 ms | 0.35 ms |
| reparse (`update_syntax`) | 1.13 ms | 10.9 ms | 0.00 ms | 0.00 ms |
| scene (layout, highlights, encoding) | 1.28 ms | 16.2 ms | 0.43 ms | 5.3 ms |
| submit and GPU | 7.93 ms | 30.4 ms | 8.88 ms | 29.0 ms |
| total without readback | 10.8 ms | 39.3 ms | 9.6 ms | 30.4 ms |

The first run agreed within a few per cent at the p50s. So highlighting adds about 1.1 ms of
reparse and 0.85 ms of scene at the median here: about 2 ms of CPU per keystroke on a
machine with a twentieth of a core free per thread. The reparse p99 above the 2 ms budget is
the budget being checked every 100 parser operations and the thread being preempted, not
parses that ran long: on an idle machine it should be rerun. A frame that only moves the
cursor reuses the last highlights (no query) and the coloured line fragments.

## 2026-11-15, terminal spike: parse throughput of libghostty-vt 1.0.1 (no verdict; machine heavily loaded)

Not a latency run and not against the 8 ms target: how fast the terminal-state library takes
a program's output, for `docs/design/decisions/terminal.md` (TERM-0003, back-pressure). Measured by
`cargo run --release -p edom-terminal --example throughput` (`terminal/examples/throughput.rs`):
64 MiB of generated output per run, fed to `Terminal::feed` in 64 KiB pieces as a pty read
loop would, median of 5 runs, each on a fresh terminal with the library's default scrollback
limit. No pty, no drawing, one thread. The second figure adds a `take_dirty` (a render-state
update and a walk of the dirty rows) after every piece, which is more often than a frame
would ask.

M1 Pro, 8 cores, macOS 27.0.1. libghostty-vt 1.0.1 built by `nix/libghostty-vt.nix` with
Zig 0.17.1, `-Doptimize=ReleaseFast -Dcpu=baseline`, linked statically. **The machine was
busy with other builds both times**: load average 10.2 before and 11.1 after the first run,
64.8 before and 55.1 after the second. Two runs, both shown; treat them as lower bounds.

MB/s, `feed` alone, then `feed` with `take_dirty` per piece:

| Output | Grid | Run 1 (load 10) | Run 2 (load 55 to 65) |
|---|---|---:|---:|
| plain ASCII lines | 80x24 | 478, 833 | 843, 836 |
| plain ASCII lines | 200x60 | 487, 553 | 564, 802 |
| SGR-heavy (a colour change per word) | 80x24 | 132, 132 | 157, 147 |
| SGR-heavy (a colour change per word) | 200x60 | 148, 145 | 155, 136 |
| UTF-8 with wide characters | 80x24 | 198, 174 | 206, 203 |
| UTF-8 with wide characters | 200x60 | 173, 139 | 257, 251 |

- The spread between runs and between the two columns of one run (the second column is
  sometimes the faster, which it cannot truly be) is the machine's load, not the library.
  What the numbers support: plain text at several hundred MB/s, colour-heavy output above
  130 MB/s, and asking for the dirty rows 16 times per megabyte costs nothing measurable.
- At 130 MB/s a 64 KiB piece takes about 0.5 ms, which bounds how long the reader thread
  holds the terminal's lock (TERM-0003).
- Upstream's 1.0.1 notes report 2,214 to 4,093 MB/s for ASCII on macOS
  (<https://lib.ghostty.org/vt/1.0.1/release-notes.html>). This run is far below that. The
  load, `-Dcpu=baseline`, short lines that scroll on every 60 bytes or so, and a different
  benchmark are candidate reasons; none was isolated.
- Build cost of the library, same machine, load average 8 to 9: first `nix build` 3 min 48 s
  (build phase 3 min 31 s), 89.3 MiB downloaded for Zig, 5.4 MB result.

## 2026-11-15: what a mode line costs (no verdict; debug build, machine loaded)

`window_mode_line_text` after PICK-0013, which the engine calls twice per window per frame
(the staleness hash and the sync): `cargo test -p petra measure_the_mode_line -- --ignored
--nocapture`, debug build (`CARGO_PROFILE_DEV_DEBUG=0`), M1 Pro, load average 12 to 18. A
100,000-line Rust file in a git project, visual state over 21 lines, 20,000 calls:
**p50 8.6 µs, p99 9.0 µs, max 519 µs** (the first call, which finds the project with `stat`
calls; later ones read the cache). So four windows add about 70 µs of debug-build work per
frame. The previous mode line was not measured, so this is not a difference; release not
run.

## 2026-11-15: the pickers (PASS for the editor's thread; the rest no verdict)

What the pickers of `docs/design/decisions/pickers.md` cost. All of it is from the ignored tests of
`core/tests/pickers.rs`:

    cargo test --release -p edom-core --test pickers -- --ignored --nocapture --test-threads=1

Release build, M1 Pro, 8 cores, 16 GB, macOS 27.0.1, ripgrep 15.2.0, files in the page cache.
**The machine was busy and the shell was at reduced priority:** load average between 9 and 32
during the runs (other builds were running), and the tests were started from an agent shell at
nice 19. At that priority timed waits are stretched: a `sleep` of 1 ms took 9 ms and a
condition-variable wait of 50 ms took 71 to 200 ms (median 179 ms), measured with a separate
program in the same shell, while a thread woken by another ran after 13 µs (median). So
everything below that contains a timer (the debounce) is an upper bound, and nothing here was
measured on an idle machine or at normal priority. No frame was drawn: these are times in the
core, not keystroke-to-pixel.

### The editor's thread while filtering 200,000 candidates: PASS

A synthetic tree of 200,000 empty files (400 directories of 500), listed by the real `rg`,
then 790 keys typed into the prompt (three inputs of 14 to 16 characters, typed and deleted,
ten times over). Two runs; the second had another build start during it.

| On the editor's thread | n | p50 | p99 | max |
|---|---:|---:|---:|---:|
| `handle_key` of a key typed into the prompt, run 1 | 790 | 6.3 µs | 25 µs | 104 µs |
| the same, run 2 | 790 | 5.7 µs | 42 µs | 154 µs |
| `poll_background` taking a result (at most 1000 candidates), run 1 | 410 | 18 µs | 34 µs | 87 µs |
| the same, run 2 | 410 | 21 µs | 105 µs | 344 µs |
| closing the prompt (the candidates are freed by the worker) | 6 | 26 to 66 µs | | |

**PASS** against the 8 ms budget, with a factor of 50 to spare at the maximum. The editor's
thread matched no candidate: the test asserts that its count of candidates matched
(`Work::candidates_matched`) stays 0.

Off the editor's thread, from a key to its results being on show (the worker matching all
200,000 and handing back the best 1000): p50 20 ms, p99 27 ms, max 28 ms in run 1; p50 21 ms,
p99 79 ms, max 123 ms in run 2. So results keep up with a key every 30 ms or so on this
machine under this load; a faster typist sees them when the typing pauses.

For comparison, the same 200,000 candidates in an ordinary prompt, matched on the editor's
thread as the minibuffer does it (MB-0005): 22.6 ms and 22.9 ms per key at the median (16
keys each run). That is why the pickers do not use it.

### Listing

| What | Time |
|---|---|
| this repository's worktree (310 files): first files in the prompt | 10 to 16 ms (8 runs) |
| the same: all listed, sorted and matched | 17 to 28 ms |
| `rg --files` there by itself, output read to the end | 17 to 30 ms (3 runs) |
| 200,000 files: `project-find-file` returns to the caller | 44 to 150 µs; 4.6 ms once, for the first prompt of the editor, under load |
| 200,000 files: first files in the prompt | 16 to 18 ms (run 1); 21 to 92 ms (run 2) |
| 200,000 files: all listed, sorted and matched | 152 to 157 ms (run 1); 228 to 316 ms (run 2) |
| `rg --files` there by itself | 126 to 155 ms (run 1); 191 to 358 ms (run 2) |
| 200,000 files without `rg`, by the walk through the file-system choke point | 262 to 270 ms (run 1); 217 to 225 ms (run 2) |
| the picker's own share, with a scripted `rg` that answers at once (4 files) | p50 0.16 ms, max 1.9 ms (30 runs) |

`poll_background` while the 200,000 files arrived: 9 to 12 calls with something to take per
listing, p50 26 to 36 µs, max 0.51 ms.

The synthetic tree has no ignore files and no nesting to speak of; a real tree of that size
was not measured. The walk reads no ignore files and does one directory listing and one
link resolution per directory.

### Ripgrep across this repository: time to the first result (no verdict)

A pattern typed at once into `project-search`, timed from before the first key until a match
is in the prompt. The search starts when the input has been left alone for the debounce
(50 ms, PICK-0005).

| Pattern | Matches | `rg` by itself | First result | All results |
|---|---:|---:|---:|---:|
| `Editor` | 939 | 34 ms | 85 to 200 ms | 104 to 221 ms |
| `minibuffer_refresh` | 7 | 27 ms | 84 to 213 ms | 97 to 225 ms |
| `fn \w+_poll` | 3 | 31 ms | 110 to 176 ms | 122 to 185 ms |

Five runs each. With a scripted `rg` that answers at once the first result came after 184 ms
at the median (30 runs, max 204 ms): that is the 50 ms debounce as this shell's timers
deliver it, and it accounts for the gap between the columns. At normal priority the expected
figure is the debounce plus `rg`'s own time, about 80 ms here; **that was not measured.**

## 2026-11-15, protocol 3: round trips of the heading motion (no verdict)

Not a latency run: a count. `page-next-heading` (`] ]` on a page) under protocol version 2
walked the page with one node query per node visited; under version 3 it asks once for the
elements with the role `heading` (`docs/design/decisions/protocol-3.md`, P3-0009). Counted by
`the_heading_motion_costs_four_requests_where_the_walk_cost_hundreds` in
`tests/integration/tests/protocol3.rs` with the real Racket runtime, as requests the host
served for one press of the key (`LispHost::requests_served`), on a live web page of 683
mirrored nodes in 40 sections. The count does not depend on the machine.

| Implementation | Requests to the core |
|---|---:|
| node walk (version 2; kept as `tests/integration/fixtures/heading-walk.rkt`) | 265 |
| `elements` query, then `run-command web-focus` (version 3) | 4 |

Each request is one round trip (about 50 µs each over the socket by experiment G below, so
roughly 13 ms against 0.2 ms of waiting; that product is an estimate, not a measurement).
The walk's count grows with the page; the query's stays at 4 until a page has more than
50,000 nodes or 1000 headings. One `elements` query visits at most 50,000 nodes on the
core's thread; how long that takes was not timed.

## 2026-11-15: PASS, 9 of 9 (machine not idle)

**Verdict: PASS.** Keystroke-to-submit p99 is under 8 ms in all nine cases, for the first time.
`edom-bench --keys 3000 --warmup 300 --require-lisp`, release, M1 Pro, 8 cores, Racket in the
loop. Load average 13.9 at the start and 7.4 at the end, so the bench printed its busy-machine
warning: the pass was achieved under load, and the tails are not a clean measurement. One run,
started from an agent shell at reduced priority. Build: everything through window splits, the
web view and the rename.

Keystroke-to-submit (the verdict) and keystroke-to-GPU-done, in ms:

| Scenario | Case | submit p50 | submit p99 | max | Verdict | GPU-done p50 | GPU-done p99 |
|---|---|---|---|---|---|---|---|
| native-typing | empty | 0.70 | 2.54 | 9.2 | PASS | 2.23 | 6.65 |
| native-typing | prefilled 10k lines | 1.12 | 3.47 | 7.6 | PASS | 3.24 | 7.44 |
| lisp-command | empty | 0.70 | 2.93 | 22.1 | PASS | 2.22 | 5.66 |
| lisp-command | prefilled | 1.14 | 3.81 | 13.7 | PASS | 3.26 | 7.42 |
| lisp-in-loop-typing | idle | 1.79 | 3.39 | 13.3 | PASS | 5.08 | 8.83 |
| lisp-in-loop-typing | busy | 0.73 | 4.90 | 17.2 | PASS | 3.30 | 8.29 |
| fake-peer | delay-0ms | 0.73 | 2.80 | 27.1 | PASS | 2.31 | 7.97 |
| fake-peer | delay-1ms | 0.78 | 4.87 | 31.6 | PASS | 3.92 | 23.31 |
| fake-peer | delay-20ms | 0.79 | 6.00 | 47.7 | PASS | 3.74 | 15.34 |

- The two fake-peer cases that failed on 2026-11-14 pass: dispatch p99 with a 20 ms command is
  4.0 ms, the invoke budget (decision E9).
- Maxima are 8 to 48 ms in every case, so single keystrokes still miss the target; p99.9 was not
  examined for this entry.
- By the stricter keystroke-to-GPU-done measure, 4 of 9 cases miss 8 ms at p99.
- GPU submission is still most of the time (0.6 to 1.5 ms at the median); scene build is 0.09 to
  0.25 ms at the median.
- The windowed path (`edom-shell --bench-keys`) was not rerun.

## 2026-11-15: the web view (no verdict)

Not the latency bench. Release build, M1 Pro, load average 9 to 15 (31 shortly before), three
runs of `just measure-web`; `j`/`k` injected every 5 ms. Key-to-handled is the time for the
editor to handle the key, not keystroke-to-pixel.

| Key-to-handled | p50 | p99 | max |
|---|---|---|---|
| Page at rest | 0.13 ms | 0.5 to 1.1 ms | 1.1 to 4.6 ms |
| While a heavy page loads (20,000 paragraphs, busy scripts) | 0.15 to 0.17 ms | 1.2 to 1.4 ms | 2.9 to 8.2 ms |
| Page adding 2,000 elements per second | 0.09 to 0.13 ms | 0.8 to 1.8 ms | 2.4 to 3.7 ms |
| 17,500-node page with a ticker | 0.13 ms | 1.4 ms | 3.3 ms |

Key-to-present on the same runs: p50 1.2 to 5.3 ms, p99 11 to 32 ms, over the 8 ms target at
p99 under this load.

| Editor's thread per mirror update | Time |
|---|---|
| Copy an 808 KB message out of WebKit | 0.16 to 0.33 ms |
| Attach a 20,000-node snapshot | 0.04 to 0.09 ms |
| Replace a 20,000-node mirror | up to 1.6 ms |
| Patch on a 17,500-node page | about 0.06 ms |

Memory (`footprint`): `edom-shell` 220 to 222 MB with no page, 239 to 240 MB with one small
page; WebKit's processes add about 60 MB (WebContent 42, GPU 13, Networking 5). The release
binary is 32.3 MB (28.8 MB before).

## 2026-11-14: large pages, release (no verdict)

Not a keystroke-to-pixel run. Release build, M1 Pro, load average 10 to 50 from other processes,
so tails are unreliable and the "before" column was taken at higher load than "after". Same
720 KB page of 5,000 paragraphs (25,011 nodes, 538,889 projected characters). Times are on the
editor's thread unless stated.

| Item | Before | After |
|---|---|---|
| Applying the fetched page | 21.4 ms | 0.055 to 0.245 ms |
| Fetch thread: decode, parse, build, project | (was on the editor's thread) | 20 to 23 ms |
| `next-link` per key | 553 µs | 1.2 µs |
| Search to the end of the page | 4.31 ms | 1.44 ms |
| Hide one paragraph (reprojects) | 1.34 ms | 1.2 ms |
| Set a class on a page node | 1.0 to 1.3 ms | 1.5 µs |
| `kill-buffer` of the page | 5.1 ms | 44 µs |
| First frame of the page (scene build) | 133 ms | 10.6 to 12.9 ms |
| Frames while the page lays out | all in the first frame | 128 frames, median 1.2 to 1.6 ms |
| Frame with nothing changed | 2.36 ms | 55 to 93 µs |
| Frame after `w` / `TAB` | 2.48 / 2.84 ms | 68 / 187 to 222 µs |
| First frame after reload | 198 ms | 11.4 to 14.5 ms (one run 58.9 ms at load 30) |

- The first frame is still over the 8 ms target: Stylo styles all 10,003 elements in one pass,
  about 7 ms.
- Sporadic frames of 3 to 37 ms, and one of 187 ms, appeared at load 10 to 33 with the same
  work counters as normal frames. Believed to be scheduling; not shown.
- GPU-side cost of these frames was not measured.

## 2026-11-14: browsing and projection, debug build (no verdict)

Not a keystroke-to-pixel run. **Debug build**, M1 Pro, load average about 9; release numbers are
owed. The page is 720 KB of HTML with 5,000 paragraphs (25,011 nodes, 538,889 projected
characters).

| What | Time |
|---|---|
| Parse alone | 118 ms |
| Applying the fetched page on the editor's thread (decode, parse, attach, project) | 305 ms |
| `w` on that page, including focus-to-root layer lookup | 36 µs per key |
| `TAB` (`next-link`) on that page | 11.2 ms per key |
| Search to the end of that page | 70 ms |
| Hiding one paragraph (reprojects the page) | 35 ms |
| Typing in another buffer while that page exists | 13 µs per key |
| Self-insert in a 9 MiB buffer | 8.4 µs per key |

Applying a page blocks input (invariant 5), and `next-link` is over the 8 ms target on this page.

## 2026-11-14: FAIL in 2 of 9 cases (first run on the styled-tree render path)

**Verdict: FAIL**, 2 of 9 cases; 7 pass. `edom-bench --keys 3000 --warmup 300 --require-lisp`,
release, M1 Pro, 8 cores. Load average 6.9 at the start and 6.3 at the end, the quietest run so
far but not idle. Lisp was in the loop. A run ten minutes earlier, started straight after the
release build at a load of 43, failed 3 of 9 (the same two plus `lisp-in-loop-typing/busy` at
8.8 ms).

Keystroke-to-submit (the verdict) and keystroke-to-GPU-done, in ms:

| Scenario | Case | submit p50 | submit p99 | max | Verdict | GPU-done p50 | GPU-done p99 |
|---|---|---|---|---|---|---|---|
| native-typing | empty | 2.12 | 3.96 | 11.7 | PASS | 4.78 | 8.46 |
| native-typing | prefilled 10k lines | 2.15 | 4.71 | 25.6 | PASS | 4.67 | 10.10 |
| lisp-command | empty | 0.97 | 3.12 | 17.9 | PASS | 2.82 | 5.75 |
| lisp-command | prefilled | 1.17 | 3.00 | 24.6 | PASS | 3.34 | 5.83 |
| lisp-in-loop-typing | idle | 2.29 | 4.77 | 16.2 | PASS | 5.79 | 9.92 |
| lisp-in-loop-typing | busy | 0.82 | 6.40 | 15.8 | PASS | 4.45 | 10.19 |
| fake-peer | delay-0ms | 0.82 | 1.20 | 2.0 | PASS | 2.47 | 3.30 |
| fake-peer | delay-1ms | 0.85 | 9.97 | 10.3 | FAIL | 2.53 | 12.03 |
| fake-peer | delay-20ms | 0.89 | 36.69 | 37.1 | FAIL | 2.76 | 39.68 |

- GPU submission (vello) is still most of the time: 0.7 to 1.9 ms at the median. Scene build is
  0.10 to 0.30 ms at the median in this bench, against 0.07 ms in the engine's own keystroke
  test; the difference is not explained.
- Medians vary by a factor of two between cases run minutes apart (0.8 ms and 2.1 ms for the
  same typing work), so the machine state still moves the numbers.
- The two failures are in dispatch, not rendering: with a peer that sleeps 1 ms per command,
  dispatch p99 is 9.1 ms, and with 20 ms it is 35.4 ms, although the invoke budget is 4 ms.
  **Cause found (decision E9):** the host enforced the budget with a timed
  wait, and macOS fires timers late for a process at reduced priority. The shells these runs
  start from are at nice 19 with utility QoS: there `recv_timeout(4 ms)` returned after 20 to
  33 ms at the median and `sleep(1 ms)` took 4.5 to 9 ms. The host now polls the clock near the
  deadline. Dispatch p99 after the fix, three runs: 1.5 to 1.6 ms for the 1 ms peer and 4.0 to
  4.1 ms for the 20 ms peer. Whether a normally launched app ever saw late timers is not known.
  A full run after the fix, at a load of 19 falling to 7 with another build running, failed 5
  of 9 on render tails, native typing included, so it says nothing about the verdict.
- By the stricter keystroke-to-GPU-done measure, 6 of 9 cases would miss 8 ms at p99.
- No GC pauses were reported while measuring.

## 2026-11-14: styled element tree, scene build only (no verdict)

Not a keystroke-to-pixel run, so no pass or fail against the 8 ms target; the latency bench has
not been rerun since the style and layout path replaced the hand layout. Release build, M1 Pro,
load average 45 to 61 (the release build had just finished), so these are medians under load.
Measured by the engine's own timing tests and examples.

| Measure | Value |
|---|---|
| Keystroke in a 100,000-line buffer, scene build (two runs) | 67 and 70 µs median, 56 µs min |
| Work per key | 0 elements restyled, 1 box rebuilt, 1 inline text shaped, 1 layout pass, 1 buffer line shaped |
| Unchanged frame | 27 µs |
| Frame where only an echo text changes | 56 µs |
| Scene build at 1k / 100k / 1M lines | 23 / 25 / 24 µs |
| `View::new` (once per window; not split between font discovery and Stylo) | 100 to 105 ms median, 156 to 168 ms first |
| First frame | 0.4 ms median, 0.7 to 2 ms first |
| `edom-shell` release binary | 14.0 MB before, 28.8 MB after |
| `Cargo.lock` packages | 300 before, 377 after |

## 2026-11-14: FAIL (new headline metric; machine still loaded)

**Verdict: FAIL**, 7 of 9 cases, at a load average of about 26 on 8 cores. Medians are usable;
tails are not. Rerun on an idle machine before drawing conclusions from p99.

The headline changed (decision F-10). It is now **keystroke-to-submit**: dispatch + pump + scene
build + GPU submission, the work the input thread does before the frame is in the GPU's hands.
GPU completion and readback are still measured and reported, but not judged. The latency gate (README,
Design) says keystroke-to-pixel; keystroke-to-GPU-done is the closest headless figure to that and is
listed beside it. `edom-bench --keys 2000 --warmup 200`, Apple M1 Pro, Racket 9.3 CS, values in
microseconds.

| Scenario / case | Submit p50 | Submit p99 | Verdict | GPU-done p50 | GPU-done p99 |
|---|---:|---:|---|---:|---:|
| native-typing / empty | 845 | 12111 | FAIL | 3787 | 30794 |
| native-typing / 10k lines | 1516 | 14967 | FAIL | 5608 | 36450 |
| lisp-command / empty | 931 | 12283 | FAIL | 3826 | 27984 |
| lisp-command / 10k lines | 1666 | 15696 | FAIL | 5868 | 35086 |
| lisp-in-loop-typing / idle | 925 | 5020 | PASS | 4029 | 36046 |
| lisp-in-loop-typing / busy | 1333 | 11733 | FAIL | 4568 | 44609 |
| fake-peer / 0 ms | 770 | 7182 | PASS | 3474 | 22028 |
| fake-peer / 1 ms | 785 | 10253 | FAIL | 3355 | 24014 |
| fake-peer / 20 ms | 814 | 36527 | FAIL | 3411 | 39064 |

- Medians to submit are 0.8 to 1.7 ms, and to GPU completion 3.4 to 5.9 ms, both inside the 8 ms
  target.
- GPU submission (vello resolving the scene and handing it to the driver) is nearly all of the
  headline: 798 of 845 microseconds at the median for native typing in an empty buffer, where
  dispatch is 7.7 and scene build 26. If p99 still fails on an idle machine, that is where to look.
- The 10k-line cases are slower because the view still copies the whole buffer text every frame.
- The fake-peer 20 ms case fails by construction: the peer's fixed delay exceeds the target.

## 2026-11-14: FAIL (measured on a heavily loaded machine)

**Verdict: FAIL.** No case met p99 < 8 ms. The run is not a clean measurement: the 1-minute load
average was 78 on 8 cores for its whole duration, from work outside the bench, so every tail
percentile is dominated by scheduling. It is recorded because it is the only run so far. Rerun on
an idle machine (`nix develop -c just bench`) before drawing conclusions from the tails.

| | |
|---|---|
| Machine | Apple M1 Pro, 8 cores (6P + 2E), 16 GiB, macOS 27.0.1 |
| Load average at start | 78.23 81.43 89.32 |
| Toolchain | rustc 1.99.1, release build; Racket 9.3 CS |
| Renderer | vello on wgpu (Metal) |
| Invoke budget | 4 ms |

### Headless pipeline (`edom-bench --keys 3000 --warmup 300 --require-lisp`)

Keystroke-to-pixel here is `Session::key` + `Session::pump` + an offscreen render of a 2560x1600
frame that waits for the GPU and reads the pixels back. One sample per key chord.

| Scenario | Case | total p50 | total p99 | max | Verdict |
|---|---|---:|---:|---:|---|
| native-typing | empty | 8.3 ms | 93.6 ms | 150.0 ms | FAIL |
| native-typing | 10k lines | 10.5 ms | 101.8 ms | 150.2 ms | FAIL |
| lisp-command (`C-c u`, `C-c s`) | empty | 8.4 ms | 96.6 ms | 156.8 ms | FAIL |
| lisp-command | 10k lines | 10.0 ms | 92.6 ms | 215.0 ms | FAIL |
| lisp-in-loop-typing | idle runtime | 7.9 ms | 75.8 ms | 148.7 ms | FAIL |
| lisp-in-loop-typing | runtime allocating | 8.5 ms | 86.2 ms | 114.3 ms | FAIL |
| fake-peer | 0 ms / 1 ms / 20 ms delay | 8.1 / 8.0 / 7.1 ms | 80.6 / 80.1 / 85.0 ms | 126.9 / 113.5 / 149.2 ms | FAIL |

Where the time goes (lisp-command, empty buffer, microseconds):

| Stage | p50 | p99 |
|---|---:|---:|
| dispatch (keymap, command, Lisp round trips up to the budget) | 8.8 | 4491 |
| pump | 2.1 | 45 |
| scene build (parley layout + vello encoding, CPU) | 136 | 1543 |
| GPU render (submit + wait for completion) | 5188 | 65061 |
| readback (bench artefact, absent from the window path) | 2909 | 49523 |

What this does and does not show:

- The parts edom's own code controls on the input path (dispatch, pump, scene build) have a
  median well under 0.2 ms combined. Dispatch p99 is the 4 ms invoke budget doing its job: a
  slow command is cut off there and continues in the background.
- The total is dominated by waiting for the GPU and by reading back a 16 MB frame, at a median of
  about 8 ms. The windowed path does neither. So this bench, as built, cannot pass on this
  machine even when idle unless the offscreen render gets much cheaper; the windowed numbers
  below are the better proxy for what a user sees.
- Lisp commands: of 118 command keys, 62 finished within the 4 ms budget and 56 went to the
  background and completed (empty buffer case). Command-key total p50 was 11.7 ms. Under an idle
  machine the control-Lisp round trip measured 0.6 ms p50 against a Racket mock (decisions/control-lisp.md).

### Lisp GC pauses

| Case | Pauses | p50 | p99 | max | Major |
|---|---:|---:|---:|---:|---:|
| lisp-command, empty | 6 | 0.37 ms | 32.1 ms | 32.1 ms | 0 |
| lisp-command, 10k lines | 6 | 1.0 ms | 79.8 ms | 79.8 ms | 0 |
| lisp-in-loop-typing, idle | 0 | | | | |
| lisp-in-loop-typing, runtime allocating | 706 | 1.8 ms | 32.9 ms | 55.2 ms | 0 |

The runtime is a separate process, so these pauses delay Lisp commands, not typing: with the
runtime allocating continuously, native keystroke dispatch stayed at 14.5 µs p50. Pause lengths
are wall-clock and inflated by the load like everything else.

### Windowed path (`edom-shell --bench-keys 210 --bench-script "h e l l o SPC C-c u" --bench-interval-ms 30`)

Real window, 1498x1820 px at scale 2, 120 Hz display (8.3 ms refresh), present mode immediate,
real Lisp runtime, same load.

| Measure | p50 | p90 | p99 | max |
|---|---:|---:|---:|---:|
| key received to frame handed to the window system | 2.2 ms | 10.7 ms | 51.2 ms | 84.3 ms |
| key received to GPU finished | 8.1 ms | 58.4 ms | 83.8 ms | 98.0 ms |

**FAIL** at p99 on both measures; the median to present is within target. Compositing and
scan-out are not included. Earlier runs without Lisp at lower (still high) load gave
key-to-present p50 1.0 ms and p99 8.2 ms.

### Experiment G: embedded Racket CS versus the subprocess

See `docs/experiments/embed-racket.md`. Median round trip for a small string: about 50 µs over
the Unix socket against 4 to 8 µs in-process through a channel. Recommendation: stay with the
subprocess.

### Looking at the system clipboard before each key (2026-11-15)

`cargo test -p edom-webview looking_for_a_clipboard_change_is_cheap -- --nocapture`, debug
build, load average 28: one read of the pasteboard's change count takes 48 µs (mean of 1000).
This is added to every key press in the window when the clipboard link is on (decision 0015):
0.6% of the 8 ms budget. Not measured in a release build or on an idle machine.

### Key scrolling on a web page: frame pacing (2026-11-15)

Release build, window not in front, https://en.wikipedia.org/wiki/WebKit, positions sampled in
the page with `requestAnimationFrame` (which WebKit runs 60 times a second; the display is
120 Hz). One run each.

| How `j` scrolls | Pixels moved per frame while the key is held |
|---|---|
| Script glide, a step added every 33 ms (WV-0014) | 14 to 35, p50 22, p95 30; uneven from frame to frame |
| The view's own arrow-key scrolling (WV-0017) | 15 to 19 after a 0.25 s ramp, with one 37-pixel frame during the ramp |

Frames arrived every 16 ms in both (p95 18 ms; 5 of 237 over 20 ms with the script glide).
During the same run the editor's main thread was held 4 ms or more 8 times, at most 11 ms,
always by a redraw. A tap of `j` moves 40 pixels with the native scrolling.

Not measured: the 120 Hz behaviour of either (the sampling cannot see it), a swipe or pinch
on the trackpad, or anything with the window in front and a person at the keyboard.

### Terminal sessions and their mirror (2026-11-15)

Apple M1 Pro, debug build (`CARGO_PROFILE_DEV_DEBUG=0`), load average 9 to 16 from other
builds; libghostty-vt 1.0.1 built `ReleaseFast`. Numbers from three runs of each test with
`--nocapture`; see docs/design/decisions/terminal.md, TERM-0008 and TERM-0009.

`cargo test -p edom-terminal --test session a_flood -- --nocapture` (`yes` for 2 s on a
200x60 terminal with 10,000 lines of scrollback, then a marker line; the editor side takes
a copy at most every 8 ms):

| | Run 1 | Run 2 | Run 3 |
|---|---|---|---|
| Bytes through the pty in about 2 s | 84 MB | 80 MB | 82 MB |
| Looks at the screen published | 235 | 231 | 236 |
| Editor-side copy (`take_update`), p50 | 38 µs | 32 µs | 38 µs |
| Editor-side copy, p99 | 139 µs | 130 µs | 145 µs |
| Editor-side copy, max | 143 µs | 137 µs | 159 µs |
| Terminal memory (library, resident) | 16.8 MiB | 16.8 MiB | 16.8 MiB |
| Mirrored scrollback lines, at most | 10,000 | 10,000 | 10,000 |

With resyncs every 100 ms during the flood (the first version), a resync of 10,000 lines
took 3.6 to 4.3 ms on the reader or writer thread and the longest hold of the terminal's
lock was 4.7 to 5.5 ms; with resyncs only after the output pauses (the version committed)
the longest hold during the flood was 1.8 ms. Neither is on the editor's thread.

`cargo test -p edom-core --test terminal -- --nocapture`:

- `real_flooding_program_does_not_hold_up_the_editor` (`yes` in a terminal, keys typed
  into another buffer, a key and a poll every few milliseconds for 1.5 s): 133 keys, key
  plus poll p50 368 µs, p99 1.1 ms, max 1.5 ms; 115 updates applied to the terminal buffer
  (2,760 rows, 4,368 scrollback lines), apply mean 376 µs, max 1.5 ms. Pass (limit 50 ms).
- `mirroring_a_key_costs_the_rows_it_changes` (the scripted shell, 3,000 lines of
  scrollback, 40 keys echoed): 40 updates, 40 rows mirrored, 78 µs per update including the
  copy from the session. The cost did not grow with the scrollback (one row per key).

Not measured: a release build; the engine's frame cost for drawing a grid (not built yet); an idle machine.

### Terminal grid pass, 200x60 at scale 2 (2026-11-15)

`cargo run --release -p petra --example terminal_bench -- 300` (built with
`CARGO_PROFILE_RELEASE_DEBUG=0`), offscreen, Apple M1 Pro (8 cores, Metal), cell 17x33 px,
frame 3440x2112 px, 300 frames per case after 20 unmeasured ones. **The machine was shared
and busy**: load average 9.5 during the first run below and 31 to 35 during the second
(other builds and tests running). Timing as in the bench harness: CPU is
`RenderTimings::scene + submit` (scene build, the grid's row building, vello's resolve,
both submissions) plus handing the snapshot to the renderer; GPU is the wait for the GPU
after submission. No readback. Dense content: every cell filled, a colour change every 3
cells, a background change every 7, bold every 11th. The vello-text rows draw the same
characters as plain monochrome buffer text (one colour, no backgrounds), so they understate
what a styled terminal would cost through vello.

Load average 9.5 (15:41):

| path | case | CPU p50 ms | CPU p99 ms | GPU p50 ms | GPU p99 ms | rows uploaded per frame |
|---|---|---:|---:|---:|---:|---:|
| grid pass | nothing changed | 0.29 | 0.62 | 2.07 | 3.45 | 0 |
| grid pass | one row changed (typing) | 0.28 | 0.54 | 2.07 | 3.51 | 1 |
| grid pass | every row changed (full redraw) | 0.81 | 1.14 | 3.28 | 5.61 | 60 |
| grid pass | scroll by one line | 0.54 | 0.83 | 3.50 | 6.14 | 1 |
| vello text | nothing changed | 1.66 | 2.02 | 7.08 | 10.67 | |
| vello text | one row changed (typing) | 1.75 | 2.23 | 6.78 | 11.00 | |
| vello text | every row changed (full redraw) | 3.72 | 7.11 | 4.92 | 11.25 | |
| vello text | scroll by one line | 1.64 | 2.15 | 4.53 | 6.14 | |
| empty buffer (the rest of the frame) | nothing changed | 0.21 | 0.40 | 1.62 | 2.54 | |

Load average 31 (15:50):

| path | case | CPU p50 ms | CPU p99 ms | GPU p50 ms | GPU p99 ms | rows uploaded per frame |
|---|---|---:|---:|---:|---:|---:|
| grid pass | nothing changed | 0.26 | 0.53 | 2.06 | 3.30 | 0 |
| grid pass | one row changed (typing) | 0.31 | 0.92 | 2.06 | 3.41 | 1 |
| grid pass | every row changed (full redraw) | 0.79 | 1.44 | 3.15 | 5.41 | 60 |
| grid pass | scroll by one line | 0.54 | 1.82 | 3.10 | 5.39 | 1 |
| vello text | nothing changed | 1.65 | 2.05 | 6.78 | 10.78 | |
| vello text | one row changed (typing) | 1.81 | 3.28 | 7.14 | 10.35 | |
| vello text | every row changed (full redraw) | 3.82 | 7.74 | 6.53 | 11.42 | |
| vello text | scroll by one line | 1.96 | 3.68 | 6.60 | 14.57 | |
| empty buffer (the rest of the frame) | nothing changed | 0.33 | 1.19 | 2.42 | 5.89 | |

Two more runs at load 31 to 35 gave grid-pass CPU p99 between 0.9 and 2.6 ms and GPU p50
between 2.1 and 3.2 ms; the GPU numbers move by a millisecond between runs on this machine.

- **Against the 8 ms p99 keystroke-to-pixel budget:** the typing case costs the input
  thread 0.3 ms at the median and under 1 ms at the 99th percentile, and the GPU about
  2 ms, of which about 1.6 ms is vello drawing the rest of a 3440x2112 frame (the
  empty-buffer row). The grid itself adds about 0.5 ms of GPU time. A full-screen redraw
  costs under 1.5 ms of CPU at p99. All are inside the budget with room; not measured here:
  the pty reader, the editor-side `update_from` (reading cells from libghostty-vt cell by
  cell), and the window path.
- **Against vello's text path,** for the same characters: the grid pass takes a fifth of
  the CPU (vello re-resolves the whole scene every frame) and a third to a half of the GPU.
- **Where the composition's cost went** (load 8 to 12, GPU p50, nothing changed, measured by
  switching parts off in a build not committed): the frame with neither the pass nor the
  erased hole 2.0 ms; the pass added 0.5 ms; vello's destination-out layer over the grid
  added 1.9 ms. That is why the grid is now drawn over vello's frame and the hole is made
  only when the interface overlaps a terminal (`docs/design/decisions/terminal.md`, TERM-0010).

### The browser bar in a page's mode line (2026-11-16, WV-0026)

Apple M1 Pro, macOS 27.0.1, release build, load average 14 to 19;
`cargo test -p petra --release --lib measure_the -- --ignored --nocapture` and
`measure_a_progress_step` (`engine/src/view/tests/bar.rs`).

| What | p50 | p99 |
|---|---|---|
| A web page's mode line text (bar, history marks, zoom, blocker), 20,000 runs | 1.04 µs | 2.3–3.7 µs |
| A file's mode line text, the same runs, for comparison | 1.08 µs | 2.3–3.1 µs |
| A frame's CPU (`View::build`, 1400x800 at scale 2), nothing changed | 5.8 µs | 6.3 µs |
| The same, the progress line moved (one element restyled a frame) | 13.8 µs | 17.7 µs |

- The text is computed twice per window per frame (the staleness hash and the sync): about
  2 µs a frame per page window.
- Before, a page's mode line cost 14 µs at the median, all of it `project_env_status` for a
  buffer with no file (it looks at the file system for the default directory). Pages no
  longer ask; other buffers without a file (the scratch buffer) still pay it.
- Progress and security are observed (key-value observing on `estimatedProgress` and
  `hasOnlySecureContent`), not polled: nothing is asked of WebKit per frame. A load of the
  test server's heavy page made 5 progress reports, `example.com` 3; each draws one frame.

### A terminal session's memory and snapshot (2026-11-16, TERM-0027)

Apple M1 Pro, macOS 27, debug build of the test (the library itself is the release build
from nix), machine loaded by other builds;
`cargo test -p edom-terminal --test ptyd memory_of_a_full_scrollback -- --nocapture`. Lines
of 79 characters in eight colours, 100 lines more than the scrollback holds.

| Size | Scrollback rows kept | Terminal | Snapshot | Encode | Decode |
|---|---|---|---|---|---|
| 80 columns, 1,000 lines asked | 459 | 400 KiB | 159 KiB | 0.14 ms | 0.24 ms |
| 80 columns, 10,000 lines asked | 9,459 | 6.6 MiB | 2.9 MiB | 1.4 ms | 3.5 ms |
| 200 columns, 10,000 lines asked | 9,813 | 16.4 MiB | 7.5 MiB | 3.3 ms | 9.3 ms |

- The library rounds the scrollback to whole pages, so fewer rows than asked are kept.
- The daemon holds one such terminal per session and edom one more per attached session,
  so a session costs about twice this while it is shown and once while detached.
- A reattach to a full 80-column scrollback sends 2.9 MiB over the socket and decodes it
  in under 4 ms. The editor then takes the scrollback as text (the session's resync).

### URL prompt over 10,000 history entries (2026-11-17, WV-0048)

Apple M1 Pro, macOS 27, debug build, machine loaded by other builds;
`cargo test -p edom-core --test history ten_thousand -- --nocapture`.

| What | Time |
|---|---|
| Recording 10,000 visits (each copies the list of pointers) | 13.3 ms in all |
| Opening the prompt (editor's thread) | 0.13 ms |
| Worst key on the editor's thread (input first, old matches kept) | 0.58 ms |
| Worst key to the new matches shown (matching thread, 10,000 pages) | 48 ms |

The editor's thread does no work that grows with the history. Not yet measured in a
release build or in the window.

### `helia-notes-add-tag`, before and after (2026-11-18, HEL-0016)

Apple M1 Pro, macOS 27, debug build, machine loaded by other builds. Before: the
`helia` CLI (as edom runs it without a daemon) on a copy of the owner's notes (4,347
entries), timed with `/usr/bin/time`. After:
`cargo test -p edom-helia --test helia add_tag_appends -- --nocapture` (fake daemon).

| Step | Before | After |
|---|---|---|
| `SPC r h` to the prompt | 1.07 to 1.16 s (`entries.list` as `helia query`, waited for) | 2.1 ms (the kept tags; the fresh list, `helia query` of the tags, 1.07 s, arrives in the background) |
| Choosing the tag to the change | 0.97 s (`helia set`) and a revert | 2.7 ms (one transaction in the buffer) |

### Annotations of a 50,000-file prompt (2026-11-18, decision 0058)

Apple M1 Pro, macOS 27, debug build, machine loaded by other builds;
`cargo test -p edom-marginalia --test marginalia a_large_prompt -- --nocapture` (memory file
system, 50,000 files in one directory).

| What | Time |
|---|---|
| `find-file` and typing `many/`: the directory listed, no file's metadata read | 12.2 ms |
| The 20 rows shown annotated the first time (20 metadata reads, formatted) | 0.11 ms |
| The same rows again (kept while the prompt is open) | 0.008 ms |

Before, the core read the metadata of the first 2,000 entries of a directory when the prompt
opened (`MAX_ANNOTATED`), whether or not they were shown; now only the rows drawn are asked
for, once each. Not measured on the real file system or in a release build.

### Lisp round trips under a heavy command (2026-11-19, decision 0064)

Apple M1 Pro, 16 GB, macOS 27, **release** build, machine loaded by other builds
(load average 11 to 22). `cargo test --release -p edom-integration --test lisp_round_trips
measure_round_trips -- --ignored --nocapture`: the real Racket runtime, a buffer of 10,000
lines of 42 characters (430,000 characters), each workload the best of three runs
(`tests/integration/fixtures/round-trips.rkt`). A request is one message the core answered;
a frame of edits and the query it went out with are two requests in one round trip.

| Workload | Before: ms | requests | µs per request | After: ms | requests | µs per request |
|---|---|---|---|---|---|---|
| Read every line (`scan-forward` to the newline, `buffer-substring` of the line) | 1,370 | 20,001 | 68.5 | 33 to 38 | 112 | 300 to 340 |
| Read the buffer at once (`buffer-substring 0 (point-max)`, split) | 31.6 | 1 | 31,600 | 30 to 31 | 1 | 30,000 |
| 1,000 edits (`goto-char` and `insert "*"` at every tenth line) | 2.3 | 2 | 1,170 | 2.8 to 3.1 | 2 | 1,500 |
| 1,000 `(point)` and 1,000 `char-after` | 64.6 | 1,000 | 64.6 | 20 to 21 | 100 | 200 to 210 |

- **One round trip costs about 65 µs** (a small query: frame, the core's thread, reply), so a
  command that asks once per character or per line is bound by the protocol: 20,000 small
  queries are 1.4 s.
- **Edits are already batched**: 1,000 inserts go out as one `ops` batch (2,048 operations or
  1 MB per batch) plus the final flush, 2 to 3 ms in all. `(point)` costs nothing: the runtime
  tracks it through its own edits.
- **Reading the whole buffer at once** costs 30 ms for 430,000 characters: the frame's
  encoding and parsing on both sides, about 70 ns a character, and Racket's `string-split`.
- **After** (decision 0064): the protocol backend reads `char-after` and short
  `buffer-substring`s from a 4,096-character piece of the text it read once, kept up to date
  through the command's own edits. Reading every line went from 1.37 s to 35 ms (40 times
  less, 112 requests instead of 20,001); 1,000 scattered `char-after`s from 65 ms to 20 ms
  (each 430 characters apart, so one read per ten). A request now carries 4 KB, about 300 µs.
- **Recommendation.** Write commands as reads of ranges and batches of edits, as they are
  now served; prefer one `buffer-substring` of the region over a loop of `char-after` when
  the command needs all of it. Native help would pay off for search (`re-search-forward`
  over the buffer in the core, returning match positions) and for line-oriented movement
  (`forward-line`, `line-beginning-position` as core queries over the rope's line index),
  which the control Lisp does not have yet. The 30 ms for a whole 430,000-character buffer
  is the frame encoding; a query for a range of lines would not beat it, so `buffer-lines`
  was not added.

## 2026-11-19, a thread per Lisp command (decision 0075)

Machine: Apple M1 Pro, loaded (four builds running). Racket CS 9.3, `racket` on a script
that does what the invoke loop now does per command: make a thread that parameterizes and
returns, and `sync` on its death or its parking semaphore; 20,000 times after 1,000 to warm up.

| What | µs per command |
|---|---|
| A command thread made, run and waited for | 5.4 |

Against the 65 µs of one round trip (above) and the 8 ms keystroke budget this is noise: a
Lisp command from a key costs at least one round trip (its `done`), so the thread adds under
a tenth. The keystroke bench was not rerun.

## 2026-11-19, elisp-lite on the coverage corpus (decisions 0105 to 0114)

Machine: Apple M1 Pro, 16 GB, macOS 27.0.1, Racket CS 9.3, loaded (three builds
running). `nix develop -c racket lisp/elisp-lite/tools/run-suite.rkt --quiet --timeout 5
all`, one process for every suite in turn. A test passes only if it passes; out-of-scope
tests (decision 0106) stay in the denominator. "Before" is the harness of 0106 on the code
of main (with the reader fix that lets compat-tests.el be read at all); "after" is branch
`elisp-coverage`.

| Suite | Version | Tests | Pass before | Pass after | Out of scope | Rate after |
|---|---|---|---|---|---|---|
| compat | 30.1.0.0 | 212 | 43 | 122 | 0 | 57.5% |
| ts | 0.3 | 39 | 0 | 34 | 2 | 87.2% |
| xr | fc4d6b5 | 28 | 0 | 24 | 0 | 85.7% |
| yaml | 1.2.4 | 6 | 0 | 4 | 0 | 66.7% |
| cond-let | 1.1.5 | 14 | 2 | 14 | 0 | 100.0% |
| llama | 1.0.6 | 24 | 0 | 4 | 20 | 16.7% |
| Emacs seq-tests | 30.1 | 52 (42 read before) | 21 | 52 | 0 | 100.0% |
| Emacs map-tests | 30.1 | 62 | 0 | 61 | 0 | 98.4% |
| Emacs pcase-tests | 30.1 | 13 | 8 | 9 | 3 | 69.2% |
| Emacs subr-x-tests | 30.1 | 47 | 29 | 43 | 0 | 91.5% |
| Emacs cl-lib-tests | 30.1 | 46 | 24 | 42 | 3 | 91.3% |
| Emacs cl-seq-tests | 30.1 | 14 | 5 | 13 | 1 | 92.9% |
| Emacs cl-extra-tests | 30.1 | 9 | 3 | 8 | 0 | 88.9% |
| Emacs gv-tests | 30.1 | 8 | 0 | 3 | 1 | 37.5% |
| **Corpus** | | **574** | **135 (23.9%)** | **433 (75.4%)** | 30 | |
| s, dash, f, ht, string-inflection, move-text | | 543 | 534 | 534 | 0 | unchanged |

Load-only packages (no suite): what loading reports, and how many functions their code
calls that elisp-lite lacks (not counting those it tests with `fboundp`).

| Package | Version | Before | After |
|---|---|---|---|
| orderless | 1.8 | stops at `completion-styles-alist`; 14 missing | loads; 0 missing; `orderless-filter` and `orderless-highlight-matches` work |
| consult | 3.10 | stops at `(require 'bookmark)`; 168 missing | same stop; 138 missing |
| transient | 0.13.9 | stops at `define-advice`; 231 missing | stops at `(require 'eieio)`; 200 missing |
| magit-section | 4.7.2 | stops at `define-advice`; 103 missing | stops at `(require 'eieio)`; 93 missing |

Start-up: instantiating `elisp-lite/main` (prelude and `lib/`), median of ten runs, 97 ms
on main, 110 ms on the branch. Suite run times on the branch: seq 3.3 s and ts 4.0 s (both
include `sleep-for` and large-list tests), every other suite under 1.2 s; loading any one
library under 20 ms.

## 2026-11-20, elisp-lite round 1 of C-22: the gate suites, staged packages and load costs

Machine: Apple M1 Pro, 16 GB, macOS 27.0.1, Racket CS 9.3, loaded (load average 14 to 19:
other worktrees building). `nix develop -c racket lisp/elisp-lite/tools/run-suite.rkt
--quiet all`, one process for every suite in turn, default 10 s per test. "Before" is the
code of main at 547183b with this branch's suite table (`suite.rkt`); "after" is branch
`elisp-round-1`. A test passes only if it passes.

### The corpus of 2026-11-19

| Suite | Tests | Before | After |
|---|---|---|---|
| compat 30.1.0.0 | 212 | 122 (57.5%) | **144 (67.9%)** |
| Emacs subr-x-tests | 47 | 43 | 44 |
| every other suite (ts, xr, yaml, cond-let, llama, seq, map, pcase, cl-lib, cl-seq, cl-extra, gv) | 315 | 268 | 268 |
| **Corpus** | **574** | **433 (75.4%)** | **456 (79.4%)** |
| s, dash, f, ht, string-inflection, move-text | 543 | 534 | 534 |

### The gate suites (GNU Emacs 30.1's own tests; nothing of Emacs's is loaded)

| Suite | Tests | Before | After | What fails most |
|---|---|---|---|---|
| test/src/buffer-tests | 406 | 3 | 3 | overlays (370 of the failures) |
| test/src/editfns-tests | 20 / 23 | 7 | 8 | the reader stopped at `#16r` before (3 more tests read); `format` corners, `transpose-regions`, fields |
| test/src/textprop-tests | 3 | 1 | 1 | text properties in edom buffers |
| test/src/marker-tests | 3 | 0 | 0 | markers in other buffers, `set-marker` corners |
| test/src/search-tests | 1 | 0 | 0 | `re-search-forward` with a syntax table |
| test/src/syntax-tests | 100 | 0 | 0 | `parse-partial-sexp`, `scan-lists`, `forward-comment` (round 2) |
| test/src/fns-tests | 81 | 22 | 36 | bool vectors, `string-version-lessp` corners, `sort` keywords; 17 tests hung on circular lists before, 1 still times out |
| test/src/data-tests | 57 | 23 | 26 | bool vectors, variable watchers, `setq-default` corners |
| test/src/keymap-tests | 46 | 11 | 11 | `where-is-internal`, `describe-buffer-bindings`, keymaps in the core |
| test/src/minibuf-tests | 65 | 12 | 30 | obarrays (were ignored); `try-completion` on obarrays, `read-from-minibuffer` |
| test/src/casefiddle-tests | 11 | 2 | 2 | case tables (`case-table` is not a feature) |
| test/lisp/subr-tests | 21 read | 9 | 10 | the reader stops at `\N{HAIR SPACE}` (no Unicode names), so the rest of the file is not read |
| test/lisp/simple-tests | 53 | 3 | 3 | `undo`, `count-lines`, `delete-indentation`, `transpose-regions` |
| test/lisp/minibuffer-tests | 31 | 0 | 0 | `completion-pcm`/`flex` styles, `minibuffer-with-setup-hook` |
| test/lisp/files-tests | 116 | 13 | 13 | `find-file` and file buffers (106), TRAMP |
| test/lisp/thingatpt-tests | 17 | 0 | 9 | `sexp` and `list` things (sexp motion, round 2), URL corners |
| cl-generic-tests | 19 | 0 | 0 | cl-generic (round 5) |
| eieio-tests, eieio-test-methodinvoke | 51 | 1 | 1 | EIEIO (round 5) |
| **Gate suites** | **1101 / 1104** | **107 (9.7%)** | **153 (13.9%)** | |

### Staged packages (only loaded)

"Missing" counts the functions a package's code calls that elisp-lite lacks, not counting
those it tests with `fboundp`; a `*` marks one in the unsupported table (it is unbound
with a reason).

| Package | Version | Before | After | Most-called missing (callers) |
|---|---|---|---|---|
| markdown-mode | v2.8 | stops at `(require 'easymenu)`; 159 | same stop; 159 | `thing-at-point-looking-at` (24, now in thingatpt), `current-indentation` (15), `skip-syntax-backward`* (7) |
| rainbow-delimiters | 2.1.5 | loads; 7 | loads; 7 | `syntax-after`* (2), `syntax-ppss`*, `parse-partial-sexp`* |
| hl-todo | v3.9.5 | stops: `text-mode-syntax-table` void; 9 | **loads**; 9 | `syntax-ppss`*, `occur`, `rgrep`, `read-directory-name`* |
| which-key | v3.6.0 | stops at `(require 'button)`; 64 | same stop; 62 | `frame-root-window` (6), `frame-char-width`* (5), `window-total-width` (4) |
| marginalia | 2.13 | loads; 65 | loads; 60 | `window-buffer`* (7), `active-minibuffer-window` (6), `documentation-property` (4) |
| consult | 3.10 | stops at `(require 'bookmark)`; 138 | same stop; 132 | `window-buffer`* (9), `selected-window`* (8), `delete-overlay`* (7) |
| embark | 1.2 | stops at `(require 'ffap)`; 301 | same stop; 297 | `make-composed-keymap` (8), `minibuffer-with-setup-hook` (6), `get-buffer-window`* (6) |
| cape | 2.10 | loads; 26 | loads; 21 | `syntax-ppss`* (4), `completion-table-case-fold` (4), `minibuffer-message` (3) |
| transient | v0.13.9 | stops at `(require 'eieio)`; 200 | same stop; 199 | `oref`* (48), `oset`* (14), `with-selected-window` (8) |
| magit-section | v4.7.2 | stops at `(require 'eieio)`; 93 | same stop; 90 | `oref`* (62), `oset`* (10), `overlay-put`* (5) |
| yasnippet | 0.14.0 | stops at `(require 'eldoc)`; 124 | same stop; 123 | its own accessors (`yas--field-start`, ...), defined after the stop |
| smartparens | 1.11.0 | stops at `(require 'thingatpt)`; 82 | stops at `(require 'help-mode)`; 82 | `overlay-start`* (9), `overlay-end`* (8), `indent-according-to-mode` (6) |
| avy | 0.5.0 | stops at `(require 'ring)`; 59 | **loads**; 59 | `selected-window`* (25), `select-window` (13), `read-char`* (13) |
| expand-region | 1.0.0 | stops at `(require 'thingatpt)`; 0 | **loads**; 0 | (its expansions need `forward-sexp`*, at run time) |
| orderless | 1.8 | loads; 0 | loads; 0 | |

### Load time and retained memory, by phase

`nix develop -c racket lisp/elisp-lite/tools/profile.rkt load LIBRARY...`, one process per
row, three runs each on the loaded machine (best and worst total shown). Not as guarded
packages: as `require` loads them. Read is text to forms; expand is `macroexpand-all` of
each top-level form after the forms before it ran; compile is the expanded form to
closures; run is running it. Retained is the memory still in use after two major
collections, against before loading.

| Libraries | Lines | Forms run | Total ms | Read | Expand | Compile | Run | Retained MB |
|---|---|---|---|---|---|---|---|---|
| dash (first runs, before the circular-list checks) | 3,531 | 344 | 11.2 - 16.4 | 6.1 - 10.2 | 1.1 - 1.2 | 1.1 - 2.9 | 0.5 - 1.9 | 1.1 |
| dash (final code) | 3,531 | 344 | 15.9 - 34.9 | 9.2 - 21.4 | 3.6 - 3.8 | 1.3 - 5.9 | 0.5 - 0.7 | 1.2 |
| compat, cond-let, llama, transient, magit-section (up to their `(require 'eieio)`) | 9,810 | 72 | 28.2 - 38.6 | 23.7 - 30.2 | 0.4 - 0.6 | 0.3 - 1.5 | 0.1 - 0.3 | 0.4 - 0.5 |

Reading dominates: about 2.6 us a line, and transient and magit-section are read whole
before their third form stops them. Expansion of dash tripled with round 1's mode macros
(`define-minor-mode` and `define-globalized-minor-mode` now expand to real definitions);
it is still under 4 ms. What loads of the transient stack is too little to say what the
whole stack will cost; that waits for EIEIO (round 5).

### A call across principals

`nix develop -c racket lisp/elisp-lite/tools/profile.rkt calls`, two runs. A guarded
package's function is wrapped (`principal-procedure`) so that it runs as the package;
`call-as-package` (lisp/runtime/package.rkt:189-243) runs each call from outside on a
thread of its own under the package's guard.

| Call | us per call |
|---|---|
| plain Racket call | < 0.01 |
| `el-call` of an Elisp primitive (the Racket entry point) | 0.7 - 0.9 |
| the owner calls package a's function | 4.4 - 8.2 |
| package a's function calls another of its own (one crossing in, then direct) | 4.6 |
| package a's function calls package b's (two crossings) | 8.5 - 10.4 |

So each crossing costs about 4 to 5 us, some 500 times a plain call. A package that
advises another's function, or adds a method to its generic function (magit on
transient), crosses on every call: a refresh of magit-status that makes tens of
thousands of such calls would spend 0.1 to 0.5 s in thread switches alone. The plan of
C-22 is continuation marks and a guard that grants the intersection of the principals
on the stack, which needs a security review (round 5).

## 2026-11-20, auto-revert's look at the files (FILES-0016)

Apple M1 Pro, macOS, APFS, a **debug** build (`CARGO_PROFILE_DEV_DEBUG=0`), the machine
loaded (load average 25 to 60 from other builds), two runs each; a release build is faster,
so these are upper bounds.

| What | Median | Max |
|---|---|---|
| A look at 100 visited files, settled (one `stat` each, nothing read): `Editor::auto_revert_check_now` (`core/tests/auto_revert.rs`, `measure_a_look_at_a_hundred_files`) | 193 - 209 us | 208 - 822 us |
| Hashing 1 MiB (`HASH_LIMIT`), the most a visit, save or racy check hashes (`core/src/auto_revert.rs`, `measure_hashing_a_mebibyte`) | 779 - 782 us | |

So the watcher's look at a hundred files every second (the default interval) is about 0.2
ms a second, on its own thread; the hash a visit or save of a file of up to 1 MiB adds on
the editor's thread is under a millisecond even unoptimised. Run them with
`cargo test -p edom-core --test all -- --ignored --nocapture measure_a_look` and
`cargo test -p edom-core --lib -- --ignored --nocapture measure_hashing`.

## 2026-11-20, the performance round: the gate with the GPU wait, the glyph atlas, damage

Apple M1 Pro (8 performance + 2 efficiency cores), 16 GB, macOS 27.0.1, release builds
(`debug = 1`), the benches run without `nice`, everything else built at `nice -n 19`. The
machine was busy throughout: load averages are given per run; tails are inflated by other
work, the GPU's especially. "Old" is the renderer before this round (main at 94d3cd1f, or
this branch with `EDOM_GLYPH_ATLAS=0 EDOM_DAMAGE=0`, which draw the same); "new" is branch
`perf-round` with the atlas (EN-0021) and damage (EN-0022).

### perf_bench (`cargo run --release -p petra --example perf_bench`), 2400x1800 at scale 2

Total = key + scene + submission + the wait for the GPU; ms p50 / p99. Old and new
interleaved in one window (load 14 to 17) and a final new run (load 6).

| case | old total | new total (load 14) | new total (load 6) | new GPU wait (load 6) |
|---|---|---|---|---|
| plain buffer: typing | 2.80 / 8.22 | 2.74 / 12.47 | 1.88 / 6.02 | 1.29 / 5.17 |
| plain buffer: j/k | 3.06 / 9.13 | 1.09 / 4.40 | 0.69 / 3.15 | 0.51 / 2.67 |
| prose, visual-line-mode: typing | 6.85 / 14.29 | 4.54 / 10.63 | 3.20 / 8.52 | 1.59 / 6.56 |
| prose: j/k | 6.73 / 12.35 | 3.79 / 8.21 | 3.21 / 7.96 | 1.57 / 6.09 |
| 4 windows: typing | 8.48 / 14.56 | 3.58 / 8.31 | 3.11 / 8.50 | 1.63 / 5.78 |
| 4 windows: j/k | 7.46 / 13.56 | 3.04 / 7.29 | 2.82 / 7.51 | 1.63 / 6.13 |
| 8 windows: typing | 9.08 / 19.93 | 4.02 / 7.97 | 3.44 / 8.24 | 1.62 / 5.57 |
| 8 windows: j/k | 10.05 / 21.27 | 3.91 / 7.17 | 3.30 / 8.68 | 1.59 / 6.53 |
| Rust file: typing a comment | 7.67 / 15.25 | 3.58 / 7.51 | 3.58 / 6.03 | 1.72 / 3.65 |
| Rust file: j/k | 6.84 / 14.46 | 3.97 / 9.86 | 2.97 / 6.36 | 1.71 / 4.97 |
| a frame with nothing changed | 6.80 / 12.62 | 0.95 / 2.73 | 0.92 / 1.91 | 0.67 / 1.57 |

The study's numbers for old on a quieter machine (2026-11-16) were prose 9.95, 4 windows
9.25, 8 windows 10.1 to 11.0 ms p99. With damage, vello redraws 0.1 to 0.3% of the frame
for a keystroke at the median (the mode line's position); the which-key panel and a
scroll past the window are whole frames. What is left of the GPU wait at the median
(1.3 to 1.7 ms) is vello's fixed cost for a small damage (it still resolves and bins the
whole scene), the full-frame copy of the layer and the text pass; the GPU tails at load 6
are 4 to 6.5 ms where the median frame is 1.6 ms, which is the shared GPU.

### The gate (`edom-bench --keys 1000 --warmup 100 --require-lisp`), 2560x1600

Verdict on keystroke-to-GPU-done p99 (bench F-11). Old: the run of 18:43, load 9 to 12;
new: 20:22, load 5 to 6.

| scenario / case | old submit p99 | old GPU-done p99 | new submit p99 | new GPU-done p99 |
|---|---:|---:|---:|---:|
| native-typing empty | 1.14 | 9.01 | 1.52 | 6.66 |
| native-typing prefilled | 1.86 | 10.89 | 1.33 | 7.15 |
| lisp-command empty | 1.54 | 4.34 | 1.95 | 7.18 |
| lisp-command prefilled | 2.20 | 7.00 | 1.97 | 7.67 |
| lisp-in-loop-typing idle | 1.18 | 4.80 | 1.28 | 7.29 |
| lisp-in-loop-typing busy | 5.04 | 6.97 | 5.21 | 7.49 |
| fake-peer delay-0ms | 1.08 | 4.49 | 1.37 | 6.98 |
| fake-peer delay-1ms | 1.87 | 3.67 | 2.09 | 6.49 |
| fake-peer delay-20ms | 4.78 | 6.57 | 5.00 | 6.89 |
| advice-hooks local-hooks | 1.51 | 5.70 | 1.31 | 6.14 |
| advice-hooks advised-native | 3.68 | 9.45 | 1.76 | 6.86 |
| advice-hooks advised-lisp | 2.31 | 6.12 | 2.15 | 6.60 |
| keymap-layers | 1.44 | 5.54 | 1.39 | 7.13 |
| prompt-annotations find-file | 1.94 | 3.95 | 2.33 | **8.42** |
| progress native-reporters | 1.34 | 5.77 | 1.30 | 7.15 |
| progress lisp-reporter | 1.48 | 9.35 | 4.92 | **10.08** |
| large-syntax typing | 3.13 | 10.06 | 6.30 | **10.63** |
| overlays typing | 2.06 | 9.56 | 2.01 | 7.66 |

**FAIL**: under F-11, old missed 6 of 18 (as F-11 would have judged it), new misses 3 of
18. The new medians of GPU-done are 2.1 to 3.8 ms against 2.1 to 5.3; the p99s cluster at
6.5 to 7.7 ms, where the GPU's own tail on a shared machine (above) leaves little room.
Several cases that were 4 to 6 ms p99 old are 6.5 to 7.5 new: those runs were 15 to 20
minutes apart under different loads, and their submit p99s moved with them (large-syntax's
submit p99 went from 3.1 to 6.3 ms, which is not the renderer); a quiet machine is needed
to say more. Windowed keystroke-to-present (`edom-shell --bench-keys`) is **unmeasured**:
it opens a window, which this round was not to do while the owner works.

### Correctness of the new drawing

`tests/glyph_atlas.rs`: the atlas's frames against vello's, a highlighted split fixture at
scale 2 and text in faces with emoji at scale 1: largest channel difference 9 of 255,
98.5 to 98.9% of pixels within 2, per text cell the same ink within a tenth.
`tests/damage.rs`: frames drawn in parts equal frames drawn whole within 4 of 255 over
ten edits. `tests/long_line.rs`: a 4 MB line draws, scene under 16 MB (it was about 8 GB).

## 2026-11-20, performance round 2: saves, searches, round trips, long lines, terminals, start

Apple M1 Pro (8 performance + 2 efficiency cores), 16 GB, macOS 27, release builds, the
benches run without `nice` and the builds at `nice -n 19`; the machine was busy (load
averages per row). "Old" is main at b46fdf0f unless a row says how it was had.

| What | Old | New | Load | How |
|---|---:|---:|---:|---|
| Editor-thread time of a save of 260 KB with 5,000 undo steps, median (max) | 15.1 ms (20.3) | 0.13 ms (0.19) | 12 | `measure_editor_thread_time_per_save` (`core/tests/auto_revert.rs`); old is the same build saving on the editor's thread |
| A `re-search-forward` of `^ +let \([a-z]+\)`, 1 MB buffer, the core's part | 102 us | 10.8 us | 20 | `measure_search_loop` (`core/src/lisp_text.rs`); old is the old algorithm in the test |
| The same, 10 MB | 1,319 us | 10.5 us | 20 | the same; the loop over all 178,571 lines took 1.9 s new, about 4 min old |
| Requests for 1,000 `string-match`es in one command | 1,000 | 1 | - | `overlays_on_matches_and_string_matches_ask_little` (`tests/integration`) |
| Requests for 200 overlays on 200 matches | 1,201 | 1,201 | - | the same; the core half of this item is not in the branch |
| A frame of a 4 MB line in `visual-line-mode`, point 2 MB in (5 frames after the first) | 12.5 to 15.7 ms | 0.87 to 1.01 ms | 10 | `a_wrapped_window_on_one_four_megabyte_line_draws_the_rows_in_view` (`engine/tests/long_line.rs`); old is the new path switched off |
| Lisp ready at start (`startup_bench`) | 234 to 247 ms | 185 to 194 ms | 9 | elisp-lite's dynamically required modules compiled or not |
| Terminal flood, `yes`, 200x60: editor-thread ms a second of output | not measured | 16.1 | 9 | `flood_bench` (new); 2.0 MiB/s through the pty, frame p99 0.41 ms |
| Terminal flood, `cat` of 50 MiB | not measured | 22.3 | 9 | the same; 117 MiB/s, frame p99 0.80 ms |

The terminal bench is new, so there is no old number; the copies it removes are listed in
TERM-0049.

### The gate (`edom-bench --keys 1000 --warmup 100 --require-lisp`), keystroke-to-GPU-done p99

The three cases that failed in round 1, run alone at load 9 to 13 (22:18): prompt-annotations
6.51 ms, progress native-reporters 5.96, lisp-reporter 6.03, large-syntax 5.35: **PASS**,
their submit p99s 2.5, 3.0, 1.6 and 3.3 ms. Nothing in this round changed their frames; their
round-1 misses (8.4 to 10.6 ms) went with the load. The full run of 18 cases (22:34 to 22:38)
met load 18 to 30 from other work: **FAIL** in 7 of 18 (native-typing empty 9.56,
lisp-in-loop busy 8.86, fake-peer delay-0ms 8.85 and delay-1ms 9.96, advised-native 8.09,
large-syntax 9.13), the others 5.1 to 7.9 ms; every submit p99 rose with it (native-typing
empty 1.5 to 5.0 ms against round 1), so that run says nothing about the renderer. A quiet
machine is still needed for a verdict.

## Remote files over an in-process host (2026-11-22, branch remote-files-1)

`core/tests/remote_files.rs::remote_operations_on_the_editors_thread_stay_quick`, debug build,
Apple M1 Pro, the relay's mux 2 and the agent on a temporary directory over a socket pair (no
network): five rounds of opening a 160 KB file, saving it and listing a 500-entry directory.
The editor's thread for each call (`open_file`, `save_buffer`, the listing's `open_file`):
median 0.12 ms, max 1.14 ms: nothing waits on the host (P1). Each poll that applied an
answer (filling the buffer, marking it saved, drawing the listing): 17 of them, median
2.07 ms, max 5.51 ms, which is the cost of putting 160 KB of text in a buffer and drawing a
listing, as a local load and dired pay. A release build and a real network are not measured
yet; P3's round trips are by construction (`Read` and `Realpath` sent together).

## Permission model step 1: one principal per connection (2026-11-25, branch perm-step-1, SEC-0169)

Apple M1 Pro, 16 GB, macOS 27, release builds, run without `nice` (builds at `nice -n 19`),
load averages 3 to 5. "Before" is the branch's base (main at 4308b2e4), measured at
23:14 before any change; "after" is the branch at 00:08.

| What | Before | After | How |
|---|---:|---:|---|
| Lisp ready at start (`startup_bench`), warm runs | 173.4, 173.6 ms | 172.8 to 187.1 ms (median 177.9, 5 runs) | `cargo run --release -p petra --example startup_bench`; the first run of each set, cold (221 to 237 ms), left out |
| Gate, keystroke-to-GPU-done p99, all 15 measured cases | 2.9 to 6.8 ms, PASS | 2.2 to 6.9 ms, PASS | `edom-bench --keys 1000 --warmup 100 --require-lisp`; fake-peer unavailable in both runs |

The owner's runtime loads one module fewer (`init/remote-control`), and a session that
uses neither guarded packages nor remote `eval` starts no other runtime, so the start and
the keys are unchanged within the noise: the largest p99 moves (advised-lisp 5.05 to
6.36 ms, lisp-in-loop busy 6.85 to 6.94) are inside what the gate moves run to run at this
load. Remote control's eval runtime costs a second sandboxed Racket process (about 140 MiB
idle, SEC-0150's measurement, not measured again) and its start (about a third of a
second) at the first `eval`, off the editor's thread; not measured here, as nothing in the
gate uses `eval`.

## Permission model step 2: a runtime per package with powers (2026-11-26, branch perm-step-2, SEC-0170)

Apple M1 Pro, 16 GB, macOS 27, release builds, run without `nice` (builds at `nice -n 19`),
load averages 3 to 4.5.

**Each runtime** (`cargo test --release -p edom-integration --test all -- --ignored
--nocapture sandbox::powered_runtime_costs`): a session with edom's init and a `C-c`
prefix, two `--package` stubs in the shared sandbox and N stub packages that hold a
program grant, each in a runtime of its own. "All ready" is from `start_lisp` to every
runtime connected and loaded (`settle_sandbox`); RSS is each process's after 500 ms idle;
the round trip is 500 `run-command`s of a stub command after 50 warm-up.

| N with powers | owner's `ready` | all ready | RSS owner / shared / each alone | stub round trip p50 / p99, shared | the same, alone |
|---:|---:|---:|---|---|---|
| 0 | 252 ms | 657 ms | 143.1 / 137.0 / - MiB | 0.167 / 0.287 ms | - |
| 1 | 252 ms | 900 ms | 143.3 / 137.1 / 135.4 MiB | 0.148 / 0.269 ms | 0.149 / 0.264 ms |
| 2 | 251 ms | 1127 ms | 143.0 / 136.6 / 135.7, 135.8 MiB | 0.146 / 0.267 ms | 0.145 / 0.238 ms |
| 4 | 254 ms | 1752 ms | 143.3 / 137.0 / 135.5 to 135.8 MiB | 0.154 / 0.277 ms | 0.153 / 0.297 ms |

A runtime of a package with powers costs about 136 MiB idle and adds about 230 to 270 ms
to "all ready" when several start at once (they boot in parallel and compete for the
cores); one started alone at a package's first load takes about the shared sandbox's
boot (`sandbox_costs` below: 649 to 660 ms from the session's start, of which the owner's
runtime is the first 250). Its stub round trip is the shared one's. The owner's `ready`,
what precedes the first frame, does not move with N: `--package` files are placed after
it. That placement moved the shared sandbox's start with `--package` files from beside
the owner's (step 1: both ready at a median 501 ms) to after it (median 659 ms, 5 runs of
`sandbox::sandbox_costs`); the app passes no `--package` file.

**The latency gate with several runtimes running** (`edom-bench --keys 1000 --warmup 100
--require-lisp --markdown`, release, at `93c1c415`): "shared sandbox only" is
`EDOM_BENCH_SANDBOX=1` (the owner's runtime and the sandbox with a stub, as step 1
measured; load 4.5 at start); "shared + 4" adds `EDOM_BENCH_POWERED=4`, four stub packages
with a program grant, each in a runtime of its own, checked running with `pgrep` (load
3.2). Keystroke-to-GPU-done p50 / p99 in µs; PASS in all 15 measured cases in both
(fake-peer unavailable in both).

| Case | shared sandbox only | shared + 4 packages with powers |
|---|---|---|
| native-typing empty | 2415.6 / 3450.9 | 2414.0 / 3421.5 |
| native-typing prefilled | 2686.6 / 3442.9 | 2686.5 / 3629.3 |
| lisp-command empty | 2410.4 / 3915.6 | 2401.1 / 3895.6 |
| lisp-command prefilled | 2707.2 / 3749.9 | 2720.3 / 3730.2 |
| lisp-in-loop-typing idle | 2379.2 / 3269.1 | 2378.0 / 3070.3 |
| lisp-in-loop-typing busy | 2570.1 / 6920.8 | 2547.1 / 6952.9 |
| advice-hooks local-hooks | 2473.5 / 4034.4 | 2447.8 / 3325.6 |
| advice-hooks advised-native | 2525.1 / 3549.3 | 2512.8 / 3836.0 |
| advice-hooks advised-lisp | 2488.7 / 4030.5 | 2482.7 / 4258.8 |
| keymap-layers remaps-and-prefixes | 2348.9 / 3282.5 | 2362.0 / 3363.8 |
| prompt-annotations find-file | 4102.7 / 6281.7 | 4134.0 / 6270.3 |
| progress native-reporters | 2725.8 / 4376.5 | 2695.0 / 4082.0 |
| progress lisp-reporter | 2559.6 / 3992.0 | 2554.0 / 4617.5 |
| large-syntax typing | 3021.7 / 4605.0 | 2987.2 / 4434.6 |
| overlays typing | 3798.0 / 4346.8 | 3858.3 / 4818.3 |

Idle runtimes cost the owner's keys nothing measurable: the p50s agree within 1.5%, and the
p99s move both ways by up to 0.7 ms, as the gate moves run to run at this load. The pump
visits each runtime's connection once a frame within the one slice (runtime R105), which
an idle runtime leaves at once.

## Permission model step 3: a typed principal in the core (2026-11-26, branch perm-step-3, SEC-0171)

Apple M1 Pro, 16 GB, macOS 27, release build at `481b26c0`, run without `nice` (builds at
`nice -n 19`), load average 4.2 at start.

**The latency gate** (`EDOM_BENCH_SANDBOX=1 edom-bench --keys 1000 --warmup 100
--require-lisp --markdown`): every key now runs inside `with_principal` (the front end's
proof is made per key) and every gate goes through `Editor::decide`. PASS in all 15
measured cases (fake-peer unavailable, as before). Keystroke-to-GPU-done p50 / p99 in µs:

| Case | step 3 |
|---|---|
| native-typing empty | 1995.7 / 2563.3 |
| native-typing prefilled | 2137.9 / 2534.8 |
| lisp-command empty | 1993.2 / 3225.8 |
| lisp-command prefilled | 2171.6 / 3205.7 |
| lisp-in-loop-typing idle | 2024.8 / 2573.6 |
| lisp-in-loop-typing busy | 2238.8 / 6584.4 |
| advice-hooks local-hooks | 1894.0 / 3569.0 |
| advice-hooks advised-native | 3907.8 / 5496.7 |
| advice-hooks advised-lisp | 2691.6 / 4896.8 |
| keymap-layers remaps-and-prefixes | 1595.9 / 2282.4 |
| prompt-annotations find-file | 2402.1 / 4074.1 |
| progress native-reporters | 2300.5 / 3213.2 |
| progress lisp-reporter | 2208.9 / 3391.6 |
| large-syntax typing | 2850.4 / 4038.7 |
| overlays typing | 2939.9 / 3540.0 |

Dispatch (`Session::key`, the keymap lookup and the command, where the principal is set
and decided) is 73.7 / 101.2 µs for native typing, against a render CPU of 833.9 /
1248.3 µs: the typed principal adds nothing measurable to the key path. The numbers are
below step 2's table above (2415.6 / 3450.9 for native typing), within the run-to-run
spread of the GPU wait at these loads, not an improvement of step 3's. The bench's sandbox
stub's `define-command` was refused at load ("its file was not loaded by the host"); the
sandbox ran, which is what the case measures.

## Permission model step 4: handles for high-value objects (2026-11-26, branch perm-step-4, SEC-0172)

Apple M1 Pro, 16 GB, macOS 27, release build at `a0b0d207` (built at `nice -n 19`, the
bench run without), load average 8.1 at the start of the full run (other work on the
machine), 4.5 for the rerun.

**The latency gate** (`EDOM_BENCH_SANDBOX=1 edom-bench --keys 1000 --warmup 100
--require-lisp --markdown`). Step 4 adds no work to the key path: handles are used by the
file worker off the editor's thread, `decide`'s `StartProgram` runs per program start,
the pick once per accepted file prompt. Full run: FAIL in 1 of 15 measured cases,
native-typing/empty at p99 9087.5 µs (its keystroke-to-submit p99 7558.4 µs, one stall of
the machine; its dispatch 99.7 / 143.9 µs, against step 3's 73.7 / 101.2, within the
spread); a rerun of that scenario alone at load 4.5: PASS, 2634.7 / 6169.5 µs (prefilled
2573.6 / 5993.8). Keystroke-to-GPU-done p50 / p99 in µs, full run:

| Case | step 4 |
|---|---|
| native-typing empty | 2389.3 / 9087.5 (rerun 2634.7 / 6169.5) |
| native-typing prefilled | 2563.6 / 5653.8 |
| lisp-command empty | 2512.3 / 5661.3 |
| lisp-command prefilled | 2683.0 / 5592.3 |
| lisp-in-loop-typing idle | 2502.9 / 5305.7 |
| lisp-in-loop-typing busy | 2424.6 / 7022.8 |
| advice-hooks local-hooks | 2236.4 / 5745.1 |
| advice-hooks advised-native | 2476.4 / 5860.0 |
| advice-hooks advised-lisp | 2171.6 / 5883.9 |
| keymap-layers remaps-and-prefixes | 1972.3 / 5336.8 |
| prompt-annotations find-file | 3265.0 / 6899.4 |
| progress native-reporters | 2141.7 / 5700.7 |
| progress lisp-reporter | 2212.5 / 5618.6 |
| large-syntax typing | 2944.2 / 6652.5 |
| overlays typing | 3493.4 / 6365.5 |

The p99s are about 2 ms above step 3's in every case, the GPU wait at twice step 3's load;
dispatch, the only part step 4 could touch, is unchanged within the spread.


## Step 13 of the package model: the upstream packages under elisp-lite (2026-11-30, branch elisp-packages, decision 0192)

Machine: Apple M1 Pro, 16 GB, macOS 27.0.1, Racket CS 9.3, load average 3 to 4.
`nix develop -c racket lisp/elisp-lite/tools/run-suite.rkt wgrep envrc marginalia`, on
main at 121862d4 with this branch's suite table and fetch pins. No verdict (no latency
measured): the question is whether the upstream package runs, against its own suite.

| Package | Version | Own suite | Loads | Passes | Stops at |
|---|---|---|---|---|---|
| wgrep | 3.0.0 | 6 tests | no | 0 of 6 | `(require 'grep)`: grep.el and compile.el are not provided |
| envrc | 0.16 | 17 tests | no | 0 of 17 | `(require 'json)`; then `inheritenv` (MELPA), `ansi-color`, `diff-mode`, `let-alist` |
| marginalia | 2.13 | none upstream | yes | (no suite) | |

Past the first stop (a scratch run with the required features provided empty and
`easy-menu-define` a no-op, nothing committed), the functions each calls that elisp-lite
lacks, by the count `try-load-library` gives:

- **wgrep**, 27: overlays (`make-overlay`, `overlay-put` 8 callers, `overlay-get` 9,
  `overlays-in` 7, `delete-overlay` 6, `move-overlay`, `overlay-start`, `overlay-end`; round
  2 of C-22), file buffers (`get-file-buffer`, `find-file-noselect`, `basic-save-buffer`;
  round 4), coding systems (`coding-system-get`, `-base`, `find-operation-coding-system`,
  `terminal-coding-system`), `buffer-disable-undo`/`buffer-enable-undo`, `y-or-n-p`,
  `get-buffer-process`, `process-status`, `previous-single-property-change`, `redisplay`,
  `substitute-command-keys`, image-mode helpers. Its suite's fixture calls `grep` and waits
  on the process, and edits through `text-read-only` properties of a real buffer. Every
  test needs rounds 2 and 4.
- **envrc**, 21 and a stop at `easy-menu-add-item`: processes (`make-process`,
  `process-file` 2, `set-process-sentinel`, `process-live-p`, `process-exit-status`,
  `process-buffer`, `kill-process`, `get-buffer-process`; round 4), `json-read-from-string`
  (2), `ansi-color-apply-on-region`, `inheritenv`, `getenv-internal`, `parse-colon-path`,
  `display-buffer`, `pop-to-buffer`, `sh-mode`, TRAMP. Its effect is a buffer-local
  `process-environment` and `exec-path` that Emacs's process functions read; on edom that is
  design §4's "pushed data" row of round 4, not built. 15 of its 17 tests run `direnv`; 2
  need eshell.
- **marginalia**, 60 (round 1's count): windows and frames (`window-buffer` 7 callers,
  `selected-window`, `window-list`, `window-width`, `with-selected-window`,
  `minibuffer-selected-window`; round 4), `documentation-property` (4), `where-is-internal`,
  `format-mode-line`, `help-function-arglist`, `symbol-file`, `project-current`,
  `process-status`, `shell-command-to-string`, package.el accessors, color.el. It works by
  advising `completion-metadata-get`, which edom's prompt (the core's, with the `annotate`
  service) never calls; `completing-read` is unbound until round 4.

## 2026-12-30, Markdown's text read with its second grammar (SYN-0013)

Release build, the owner's Mac (Apple Silicon, macOS 27.0.1), other work running (load 5 to
8), `cargo run --release -p edom-syntax --example measure -- FILE` with
`docs/spec/web/browser-security.md` (2,043 lines, 163 KB), typing 552 characters in the
middle and deleting them, 60 lines highlighted after each:

| | p50 | p99 | max |
|---|---|---|---|
| edit and incremental reparse | 0.54 ms | 1.10 ms | 7.0 ms |
| highlights of 60 lines, blocks and text | 0.92 ms | 1.52 ms | 2.8 ms |

15 of 1,104 reparses went over the 2 ms budget to a thread. Not compared with the block
grammar alone on the same file, and the keystroke-to-pixel bench was not rerun.

Reading ordinary text takes about 1 us a byte. Text made to be slow, read to the end
without a limit: 22 KB of `*a _b ` 20.4 s, 25 KB of `**a *b ` 10.3 s, 15 KB of `![[` 0.56 s.
With R60's limits the first call for 129 such lines took 5.2 ms (one parser callback can run
some milliseconds past the 2 ms), and later ones nothing.
