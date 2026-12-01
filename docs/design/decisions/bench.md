# Decisions: the latency bench (F)

Same format as `../decisions.md`.

## F-1 Keystroke-to-pixel ends when the frame's pixels are in memory

- **Date:** 2026-11-13
- **Context:** MTS criterion 7 asks for keystroke-to-pixel latency. The bench must run headless
  and in CI, so it cannot include the window system.
- **Decision:** One sample per key chord: clock reading, `Session::key`, reading,
  `Session::pump`, reading, `Renderer::render` into a `Frame`, reading. `total` is the sum of the
  three parts (dispatch, pump, render). Every keystroke renders a full frame; there is no
  coalescing. Event delivery and presentation are not included, and every report says so and
  points at the shell's `--bench-keys` mode for the windowed path.
- **Alternatives:** timing only dispatch (not a pixel number); driving the real window (not
  headless; that is workstream B's `--bench-keys`).

## F-2 Percentiles are exact nearest-rank, no interpolation

- **Date:** 2026-11-13
- **Decision:** With `n` samples sorted ascending, percentile `p` is the sample at 1-based rank
  `ceil(p/100 * n)`. All samples are kept (three `u64` per keystroke), so nothing is estimated.
  The histogram (1-2-5 buckets from 1 µs to 1 s) is for reading the shape only; no number is
  derived from it.
- **Alternatives:** linear interpolation (reports values that never occurred, and understates a
  tail made of a few outliers); HDR-style histograms (a dependency, and lossy for no gain at
  these sample counts).

## F-3 Std only, no bench framework

- **Date:** 2026-11-13
- **Decision:** No dependencies beyond the workspace crates. Argument parsing, the JSON writer
  and the JSON reader used by tests are hand-written (`cli.rs`, `json.rs`). A `build.rs` records
  the rustc version and opt-level so the report states what was actually compiled.
- **Alternatives:** criterion (built for throughput micro-benchmarks, not per-event latency
  distributions with a process in the loop); serde_json and clap (convenient, not needed).

## F-4 A command key is a keystroke like any other

- **Date:** 2026-11-13
- **Context:** A Lisp-bound key waits for `done` up to the invoke budget, so its latency is
  bounded by the budget, not by typing costs.
- **Decision:** The per-case verdict is `p99(total) < target` over all keystrokes, command and
  prefix chords included. Native keys and command keys are also summarised separately so a
  budget-shaped tail can be told from a slow renderer. With the default workload (a command
  after every 20 or more typed characters) command chords are about 4 % of keystrokes, so they
  do reach p99.

## F-5 At most one background command at a time in the command workloads

- **Date:** 2026-11-13
- **Context:** Unpaced synthetic typing is thousands of times faster than a person. A command
  that overruns its budget would pile up hundreds of concurrent background invocations, which
  no user produces.
- **Decision:** In `lisp-command` and `fake-peer`, before the first chord of a command the
  runner waits, untimed, until no command is in the background. Typing between commands is not
  held back, so the keys after a slow command do overlap with it. In the busy case of
  `lisp-in-loop-typing` the command is skipped instead of waited for, so typing never pauses.
- **Alternatives:** no gate (measures a pile-up); waiting after every command (typing would
  never overlap a background command, which is the thing to demonstrate).

## F-6 `lisp-in-loop-typing` is paced; the busy case loads its own init file

- **Date:** 2026-11-13
- **Context:** Back-to-back keystrokes finish a case in milliseconds, too short to overlap any
  Lisp GC. And nothing in the exported API makes the runtime allocate.
- **Decision:** That scenario sleeps at least 200 µs between keystrokes, outside the timed
  region. For the busy case the bench starts the runtime with
  `init_files = [lisp/init/main.rkt, bench/lisp/busy.rkt]`; the second file registers
  `bench-churn` on `C-c b` through `runtime/api`, a command that allocates for about 40 ms. If
  the runtime does not start that way, or the key is not bound, the busy case is reported as not
  measured with the reason and the idle case stands alone.
- **Assumption to check at integration:** naming init files replaces the default one, and an
  init file is a Racket module loaded for its registration side effects.

## F-7 Default frame is 2560x1600

- **Date:** 2026-11-13
- **Decision:** The default `--frame` is a 1280x800 window at 2x scale, the pixel count a
  MacBook window really has. A full redraw of it is the honest cost for the target platform.
  The size is printed in every report.
- **Alternatives:** a small frame (flatters the renderer).

## F-8 Overall verdict does not claim more than was measured

- **Date:** 2026-11-13
- **Decision:** The overall line is PASS, FAIL, INCOMPLETE or NO DATA over the measured cases,
  followed by a sentence saying whether a real Lisp runtime was in the loop. A run with Lisp
  unavailable can pass its native cases but states that it does not demonstrate criterion 7.
  The exit status is 0 for any completed run; `--require-lisp` makes a missing runtime exit 1.
  Reports also warn loudly about a debug build and about a machine whose 1-minute load average
  exceeded its core count when the run started.

## F-9 The render stage may be a GPU and may be missing

- **Date:** 2026-11-14
- **Context:** The lead announced that the shell renderer is moving to vello on wgpu behind the
  same `Renderer::render(&Editor, &mut Frame)` API. Rendering into a `Frame` then means an
  offscreen GPU render plus a readback; construction can be slow or impossible (no adapter).
- **Decision:** `render_stage.rs` owns the renderer. It is built once per run, outside every
  timed region, and draws 8 frames before any case starts (plus each case's own warm-up
  keystrokes). The stage is labelled "render (offscreen, includes readback when GPU)" and the
  reports state that the readback is a bench artefact absent from the windowed path. The single
  call into the renderer is `render_once`, marked as the extension point: it returns a
  `RenderBreakdown` (scene build / GPU render / readback) that is all `None` today, so those
  rows and columns print "n/a"; switching it to the shell's breakdown API is a change to that
  one function. Construction and each render run under `catch_unwind`: if either panics the
  stage becomes unavailable with the reason, the renderer is not used again, dispatch and pump
  are still timed, `total` becomes dispatch + pump, and such a case is INCOMPLETE, never PASS.
- **Alternatives:** letting the panic abort the run (loses the dispatch and pump numbers on a
  machine without a GPU); a renderer per case (pipeline compilation would land in or near the
  measurements, and cost seconds per case).
- **Superseded in part by F-10:** the stage is now two calls (`submit`, `finish`) and its label
  is "render CPU (scene build + GPU submission)". The rest stands.

## F-10 The headline is keystroke-to-submit; GPU time and readback are reported, not judged

- **Date:** 2026-11-14
- **Supersedes:** F-1's definition of the total, and the stage label in F-9.
- **Context:** Under F-1 the total ended when `Renderer::render` returned: after the bench had
  blocked until the GPU finished the frame and then copied a 16 MB frame back into memory. On
  the one recorded run (`../measurements.md`, 2026-11-14, a heavily loaded machine) those two
  steps were about 8 ms at the median (GPU 5.2 ms including submission, readback 2.9 ms)
  against 0.15 ms for dispatch, pump and scene build together. The bench could not meet
  p99 < 8 ms whatever the editor's own code did, while the windowed path, which presents and
  never reads back, had a median of about 2 ms. The verdict was measuring the harness.
  Readback exists only because the bench has no window. Waiting for the GPU is arguably part
  of "pixel", but it is not something the input loop blocks on: the shell submits, presents
  and returns to the event loop (B-3).
- **Decision:**
  - The headline, and the only number the verdict uses, is **keystroke-to-submit**: clock
    reading, `Session::key`, reading, `Session::pump`, reading, scene build plus vello
    resolving the scene and submitting its GPU work to an offscreen target
    (`Renderer::submit_offscreen`), reading. It is dispatch + pump + render CPU: the CPU work
    the thread handling input does before the frame is in the GPU's hands. A case passes when
    its p99 is below the target.
  - Excluded from it: delivery of the key by the OS and window system, the GPU executing the
    submitted work, handing the frame to the window system, compositing and scan-out. It is
    therefore a lower bound on keystroke-to-pixel and every report says so. The shell's
    `--bench-keys` mode measures the windowed path (key received to frame presented, and to
    GPU finished).
  - Still measured for every keystroke, after the last headline reading, and reported as
    separately labelled rows and columns that never enter a verdict: **GPU wait** (blocking
    until the GPU has finished the frame), **readback** (copying the frame into memory,
    labelled a bench artefact, in no total), and a second total **keystroke-to-GPU-done** =
    keystroke-to-submit + GPU wait, per keystroke.
  - The frame is completed (wait, then readback) inside the per-key loop, before the next
    keystroke. Every frame is really drawn, nothing queues up on the GPU, and each submission
    meets an idle GPU.
  - Shell API added for this: `Renderer::submit_offscreen(&Editor, width, height)` and
    `Renderer::read_back(&mut Frame)`; `Renderer::wait_for_gpu` already existed.
    `Renderer::try_render` is the same three steps in one call and is unchanged for callers.
  - JSON: `schema` is 2. A case's `total` is now `keystroke_to_submit`, `render` is
    `render_cpu`, `gpu_render` is split into `gpu_submit` and `gpu_wait`, and
    `keystroke_to_gpu_done` is new. Top-level `verdict_metric` and `not_in_verdict` name which
    is which.
- **What this does not show:** with the GPU idle at every submission, the bench says nothing
  about a submission that has to wait behind a frame still on the GPU, which fast typing in a
  real window can produce. Submission time also depends on the driver; it is CPU time on the
  input thread but not all of it is edom's code. And MTS criterion 7 says keystroke-to-pixel:
  a PASS here is a statement about the input thread's work, to be read next to the windowed
  numbers, not a replacement for them.
- **Alternatives:** keeping F-1 and only dropping the readback (the verdict would still
  include a GPU wait the input loop never makes, and still be decided by GPU scheduling);
  making keystroke-to-GPU-done the headline (closer to "pixel", same objection, though it is
  reported so the choice can be revisited with numbers); skipping the wait and readback
  altogether (frames would pile up on the GPU queue, later submissions would be timed against
  a backlog, and nothing would confirm a frame was drawn); a present-less swapchain in the
  bench (needs a window, which is the shell's `--bench-keys`).

## F-11 The verdict is keystroke-to-GPU-done

- **Date:** 2026-11-20
- **Supersedes:** F-10's choice of the number the verdict uses. Its clocks, the readback and
  the JSON fields stay.
- **Context:** Under F-10 every case passed while the frames behind them were not drawn in
  time: the gate run of 2026-11-20 (`../measurements.md`) had keystroke-to-submit p99 of 1.1
  to 5.0 ms in every case and keystroke-to-GPU-done p99 of 9.0 to 10.9 ms in six of
  eighteen. The input loop does not block on the GPU, but a key's frame is not on screen
  before the GPU has drawn it, and MTS criterion 7 is keystroke-to-pixel. F-10 named this
  alternative and left it to be revisited with numbers; these are the numbers.
- **Decision:** a case passes when the p99 of keystroke-to-GPU-done (keystroke-to-submit plus
  the GPU wait, per keystroke, no readback) is below the target. A case whose GPU wait was not
  timed (the null stage of the bench's own tests) is judged by keystroke-to-submit, and the
  report names which total it judged. JSON `schema` is 3: `verdict_metric` is
  `keystroke_to_gpu_done` (or `keystroke_to_submit` when no case timed the wait) and
  `not_in_verdict` is `["readback"]`. Keystroke-to-submit is still reported as the CPU part.
- **What this does not show:** compositing and scan-out (the window server adds up to a
  refresh), and a frame queued behind another still on the GPU. The windowed
  `--bench-keys` mode is still the measure of those.
- **Alternatives:** judging both totals (two verdicts for one criterion); adding a fixed
  allowance for the GPU (a guess where a measurement is available).
