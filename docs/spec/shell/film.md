# Films of scripted runs and the demo

## 1. Scope

How a scripted run of the app (`edom-shell --script FILE`, or a distribution's binary)
films itself: the script steps `film`, `pace`, `caption` and `size` (`shell/src/script.rs`,
`shell/src/runner.rs`, `shell/src/film.rs`), the files a film writes, and the demo built
from such films (`scripts/demo.py`, `demo/`, `just demo`). Decision 0204 says why.

It is not responsible for: what the engine draws (`spec/engine/rendering.md`), what web
views show (`spec/web/browser.md`), the rest of the script language (tooling, see
`shell/src/script.rs`), or how the video files are encoded beyond the ffmpeg arguments the
demo passes.

## 2. Terms

- **Frame** (of a film): a picture of the focused editor frame as the app shows it, at the
  frame's size in physical pixels.
- **Web view**: a native view that shows a page or a PDF over a window's box (a web
  surface, `Engine::web_surfaces`), which the engine leaves undrawn.
- **Picture** (of a web view): what WebKit (or PDFKit) draws of the view on request, the
  same as the `snapshot` step writes.
- **Demo home**: the temporary directory the demo gives the app as `HOME`.

## 3. Interface

Script steps (one a line, as the other steps):

| Step | Effect |
|---|---|
| `film DIR [FPS]` | start a film in DIR at FPS frames a second (1 to 120, default 30); a film under way ends first |
| `film stop` | end the film and wait for its files; fails when no film is under way |
| `pace MIN MAX` | from now on, `key` and `type` feed one chord at a time and wait MIN to MAX ms after each (0 <= MIN <= MAX <= 10000) |
| `pace off` | `key` and `type` feed all their chords at once (the default) |
| `caption TEXT` | show TEXT in the echo area (`Editor::set_message`) |
| `size W H` | ask for the focused frame's window to be W by H points (200 to 8192 wide, 150 to 8192 high) |

Files in a film's directory: `frame-NNNNNN.png` (six digits, from 0), `frames.ffconcat`,
and while it runs `.pages/` (the web views' pictures).

The demo: `just demo` (`python3 scripts/demo.py`), options `--binary` or `--app`, `--watch`,
`--config`, `--project-from`, `--shots` (names or topics: `terminals,git-1`), `--out`,
`--work`, `--home-in`, `--page`, `--fps`, `--width`, `--gif-width`, `--gif-fps`,
`--gif-limit`, `--copy-to`, `--keep-frames`. Shots are `demo/shots/TOPIC.script` or
`TOPIC-what.script`; the first comment line of each says what it shows, and its
`#! WORD: VALUE` lines what it needs: `setup` (a script of `demo/setup/` run in the demo
home first), `needs` (a program that must be on `PATH`), `init` (a form for the init file),
`clone`, `flags` and `path`.

`--app edom.app` films an application bundle that is built already, with its own Lisp, and
builds nothing.

## 4. Behaviour

- **R1.** *A film is the engine's frame, not a screen capture.* While a film runs, the
  runner MUST take a frame at most every 1/FPS seconds of the monotonic clock, at each pass
  of the script (every 5 ms in the app), by rendering the focused frame into memory
  (`Engine::render_to_frame`). It MUST NOT capture the screen or a window, so it works with
  the window invisible (WV-0058). A frame late by more than one interval MUST NOT make the
  next ones come early: the next is due one interval after it.
- **R2.** *Frames that repeat are written once.* A frame equal, pixel for pixel, to the one
  before it (after R3) MUST NOT be written. Every other frame MUST be written as
  `frame-NNNNNN.png`, numbered from 0 in the order taken, as an 8-bit RGB PNG of the
  frame's size.
- **R3.** *Web views are pasted from their pictures.* For each web view shown in the focused
  frame, the film MUST ask the view for a picture whenever none is being made for it and
  the last was asked for at least 50 ms before, and MUST paste the newest picture that has
  arrived over the view's box (`rect`), scaled to the box by nearest sample, only inside
  the part of the box that is shown (`clip`) and the frame. Until a view's first picture
  arrives its box is left as the engine drew it; but a film's first frame MUST NOT be
  written while a view shown has no picture yet, for at most 2 seconds of the film. Pictures are pasted into the frames taken
  after they arrive, and each picture's file MUST be removed once read.
- **R4.** *The manifest says how long each frame was shown.* When a film ends it MUST write
  `frames.ffconcat`: the line `ffconcat version 1.0`, then for each frame written, in
  order, `file 'NAME'` and `duration S` (seconds, six decimals) from the time it was
  taken to the time the next written frame was taken, or for the last one to the film's
  end; then the last frame's `file` line again. A film with no frame writes the first line
  alone.
- **R5.** *A film starts clean and leaves only its files.* Starting a film in DIR MUST make
  DIR if it is missing and remove from it the files of an earlier film (the `frame-`
  files with six digits, the manifest, `.pages/`) and nothing else. When a film ends,
  `.pages/` MUST be removed.
- **R6.** *A film that falls behind drops frames, never pictures.* At most six frames MAY
  wait for the film's thread; a frame taken while six wait MUST be dropped and counted. A
  picture that arrives MUST NOT be dropped. The editor's thread MUST NOT compare, paste,
  decode or encode: it renders, asks for pictures and hands frames over.
- **R7.** *Paced keys.* After `pace MIN MAX`, a `key` or `type` step MUST feed its chords
  one at a time, each at a pass of the script, the next no sooner than a pause after the
  one before, and MUST end a pause after its last chord. Each pause MUST lie in [MIN, MAX]
  ms and come from a fixed pseudo-random sequence, so that a script waits the same each
  run.
- **R8.** *Caption and size.* `caption TEXT` MUST set the echo area's message to TEXT.
  `size W H` MUST ask the focused frame's OS window for that inner size in points without
  showing, ordering or activating it; the frames that follow have the size the engine is
  given when the window reports it.
- **R9.** *A film always ends with its manifest.* A film MUST end, writing its files (R4,
  R5), at `film stop`, at a later `film` step, at the script's last step, at `quit`, and
  at a step that fails; the runner MUST say `ok   film DIR: N frames, W written, D dropped,
  T ms`. A film that cannot write its files makes the step that ended it fail.
- **R10.** *The demo shows nothing of the owner's.* `scripts/demo.py` MUST run each shot
  with `HOME` set to a new demo home, `--script` (so no session, history, trust file,
  grants, packages, downloads, blocker lists, cookie jar, Keychain key or instance lock of
  the owner's is read or written: spec/shell/app#R6, R7, R10, R11), `--web-ephemeral`,
  `--no-activate`, `--titlebar`, `--init-home` the demo home and `--init-cache` a directory
  in the work directory, and `EDOM_TEST_INVISIBLE=1`. The demo home MUST be made under
  `--home-in` (`/tmp`), not under the work directory, whose path may name the owner, and
  named by its real path, so that the app shortens the paths below it to `~`. Its init file
  loads `demo/config/demo.rkt`, and nothing of the owner's configuration unless `--config`
  names one; of that it MUST copy only `keys.rkt`, `ui.rkt` and `commands.rkt`, never
  `private.rkt`, `web.rkt` or `packages.rkt`. In the copy of a bundle's programs that
  `--app` runs, the owner's home directory MUST be replaced by the demo home, which has a
  path of the same length: a build names its source files by their paths, and help shows
  them. The project the
  shots work in MUST be a clone of edom's public history into the demo home: the local
  `public` branch as it is when the demo runs, else the published repository.
- **R11.** *The demo is invisible.* Each shot's app MUST be watched while it runs and killed
  at once, failing the demo, if one of its windows is on the screen, it is the active
  application, or its activation policy is not prohibited once it has a window, as the
  windowed tests are watched (`shell/tests/support`).
- **R12.** *The videos.* For each shot the demo MUST make `NAME.mp4` (H.264, `yuv420p`,
  `+faststart`) from a constant-rate sequence of its frames, each frame for as long as its
  manifest says (R4), and `NAME.gif` from the MP4 (a palette made from the whole shot,
  then used with dithering), made again at a lower frame rate or width while it is larger
  than `--gif-limit` (1.5 MB); and `index.md`, each GIF with its length, size and what it
  shows. Unless `--keep-frames`, a shot's frames are removed once its videos are made.

## 5. State and persistence

A film keeps in memory the newest picture of each web view and the last frame written.
On disk it writes only in its directory (R2, R4, R5). The demo writes only in its work and
output directories.

## 6. Errors

| Error | Message |
|---|---|
| `film` given 0 or more than 120 fps, or more words | `line N: film: F frames a second is not 1 to 120`, `film <dir> [fps] or film stop` |
| `film stop` with no film | `film stop: no film is being taken` |
| The directory cannot be made or a file written | `film DIR: ERROR` (the step fails) |
| `pace` out of range | `line N: pace: min <= max <= 10000 ms` |
| `size` out of range | `line N: size: 200 to 8192 points wide, 150 to 8192 high` |

## 7. Security

A film reads only what the app draws and what web views draw of themselves. The script
that starts it is the caller's, as any `--script` is. The demo's privacy is R10, R11.

## 8. Performance

The editor's thread renders one frame into memory per frame taken (R1, R6); the rest is on
the film's threads (one, and three that encode).

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `shell/tests/film.rs::a_film_writes_a_frame_for_each_change_and_how_long_each_was_shown`, `shell/tests/web.rs::a_film_shows_the_page_in_the_box_the_engine_leaves_to_the_web_view` (window), `shell/src/script.rs::tests::the_filming_steps_parse` (the step's arguments) |
| R2 | `shell/tests/film.rs::a_film_writes_a_frame_for_each_change_and_how_long_each_was_shown` |
| R3 | `shell/src/film.rs::tests::a_picture_is_pasted_scaled_into_its_box_and_only_inside_the_clip`, `::a_web_views_picture_is_pasted_into_the_frames_after_it`, `shell/tests/web.rs::a_film_shows_the_page_in_the_box_the_engine_leaves_to_the_web_view` (window) |
| R4 | `shell/src/film.rs::tests::the_manifest_gives_each_frame_its_time_on_screen_and_repeats_the_last`, `::repeated_frames_are_written_once_and_the_manifest_lasts_until_the_end`, `shell/tests/film.rs::a_film_writes_a_frame_for_each_change_and_how_long_each_was_shown` |
| R5 | `shell/src/film.rs::tests::a_frame_round_trips_through_png`, `::repeated_frames_are_written_once_and_the_manifest_lasts_until_the_end` |
| R7 | `shell/tests/film.rs::paced_keys_are_fed_one_at_a_time_each_after_a_pause`, `shell/src/script.rs::tests::the_filming_steps_parse` |
| R8 | `shell/tests/film.rs::a_film_writes_a_frame_for_each_change_and_how_long_each_was_shown` (caption), `shell/src/script.rs::tests::the_filming_steps_parse` |
| R9 | `shell/tests/film.rs::a_film_writes_a_frame_for_each_change_and_how_long_each_was_shown` (the script's end), `shell/tests/web.rs::a_film_shows_the_page_in_the_box_the_engine_leaves_to_the_web_view` (quit, window) |

R6 (dropping under load, and that the editor's thread does no more than it says) is
unchecked; the drops are reported in R9's line. `size`'s effect on the window (R8) is
checked only by the demo's frames having the size asked for. R10, R11 and R12 are checked
by `scripts/tests/test_demo.py` (Python, run by `just test-scripts`; the spec checker reads
only Rust and Racket tests): the configuration copied, the environment and arguments of a
shot, the programs of a bundle, the watch's verdicts and the ffmpeg arguments.

## 10. Divergences

None.
