# The macOS app

Specification of `edom-shell`, the program that puts edom in OS windows: its command line,
its start, its frames' windows, the keys and pointer events it hands the engine, what it does
when a handler panics, safe mode, quitting, the one-edom lock and the application bundle.
Written from `shell/src/{main,app,keys,held,panics,startup,session,instance,system_open,appearance,lib}.rs`,
`engine/src/root.rs`, `scripts/{make-app,check-app,bundle-lib}.sh` and the decisions B-1 to
B-6, SHELL-0001 to SHELL-0004, 0023, 0036, WIN-0018 to WIN-0021, WV-0057, WV-0058.

## 1. Scope

The shell is responsible for:

- parsing the command line and deciding, from it, which files and directories this run
  reads and writes (the *run kind*, R1 to R14);
- the start sequence up to the first frame, including the start marker and safe mode;
- the one-edom lock and handing a second launch's request to the running edom;
- one winit window per editor frame, its surface, place, scale and appearance;
- translating winit key events into key chords and edom's own repeat of held keys;
- handing pointer, wheel and window events to the engine;
- catching panics in the event loop, the panic log and degraded mode;
- what happens when the loop ends: the session, history, picks, saves and undo histories
  written, and a restart;
- the application bundle's contents and the tools path.

It is not responsible for: what any key does (the keymap, `spec/input`), drawing (the engine,
`spec/engine/rendering.md`), the session file's format and what is restored
(`Editor::session`, `Editor::load_session`, the core's specification), web views, cookies,
the blocker and extensions (`spec/web/browser.md`), terminals and `edom-ptyd`, the editor
server's protocol beyond the open request, and the test script language (`shell/src/script.rs`,
tooling, not product).

## 2. Terms

- **Measured run**: a run given `--bench-keys`, `--script` or `--exit-after-ms`. It is the
  editor's `noninteractive` (`Editor::set_noninteractive`, decision 0151).
- **Plain run**: a run that is not measured. **The owner's real run** is a plain run with
  no `--session-file` and no `--web-dir`.
- **Data directory**: `~/Library/Application Support/edom`, the parent of the default
  session path (`edom_shell::session::default_path`); undefined when `HOME` is unset or
  empty.
- **Frame**: an editor frame (`Editor::frames`); its **OS window** is the winit window the
  shell opened for it (`OsFrame`).
- **Site**: a place in the event loop that catches panics (`panics::Site`), with a name
  shown to the user (`Site::name`): `start`, `session restore`, `timer`, `session save`,
  `auto-save`, `key repeat`, `script`, `key`, `redraw`, `pointer`, `window event`,
  `background message`, `frame update`, `exit`, `quit`.
- **Start marker**: the file `starting` beside the session file (§5).
- **Safe mode**: a run that does not restore the session and does not save over it until
  the owner restores it (SHELL-0003).
- **Degraded mode**: the window state after repeated caught panics, in which only a notice
  is drawn and only `s`, `c` and `q` are read (SHELL-0002).
- **Second launch**: an `edom-shell` that finds the one-edom lock held by another process.

## 3. Interface

### 3.1 Command line

`edom-shell [options] [file...]`. Each option may be written `--flag value` or
`--flag=value` (only for arguments starting with `--`). An argument not starting with `-` is
a file or, if it starts with `http://` or `https://` (ASCII case-insensitive), a URL.

| Option | Value | Meaning |
|---|---|---|
| `--no-lisp` | | do not start the Lisp runtime |
| `--dev-lisp` | | run the checkout's Lisp (`$EDOM_ROOT`) inside a bundle; also set by `EDOM_DEV_LISP=1` |
| `--emacs` | | start with `evil-mode` off |
| `--exit-after-ms` | N (u64) | end the loop N ms after the first window opened (the usage text: "close the window N milliseconds after it first opened") |
| `--titlebar` | | show macOS's title bar |
| `--vsync` | | present FIFO instead of immediately |
| `--frame-log` | | print each frame's timing to stderr |
| `--bench-keys` | N (u64) | inject N chords, print a JSON summary, exit |
| `--bench-script` | key syntax | the chords to inject, cycled; needs `--bench-keys` |
| `--bench-interval-ms` | N | wait N ms after each frame before the next chord; needs `--bench-keys` |
| `--no-session` | | neither restore nor save the session |
| `--safe` | | start in safe mode (as Option held at launch does, in a run with a session, R29) |
| `--no-ptyd` | | terminals' programs run in edom |
| `--ptyd-dir` | DIR | the terminal daemon's directory |
| `--remote-ptyd` | COMMAND | what `terminal-remote` runs on the other machine |
| `--session-file` | PATH | the session file |
| `--no-web` | | no system web view; pages use the built-in renderer |
| `--web-ephemeral` | | cookies and site data in memory only |
| `--web-dir` | PATH | the cookie jars' directory |
| `--web-test-key` | 64 hex digits | seal the jars with this key, not the Keychain's |
| `--web-keep-site-data` | | keep the default profile's site data in a measured run |
| `--trust-file` | PATH | the trusted-directories file |
| `--package-dir` | PATH | where `use-package` keeps fetched packages |
| `--downloads-dir` | PATH | where pages' downloads go |
| `--history-file` | PATH | the browsing history |
| `--web-inspectable` | | let Safari's Web Inspector attach |
| `--web-extension-apps` | DIR | look for Safari web extensions in DIR's applications, accept ad hoc signatures; needs `--script` |
| `--no-clipboard` | | keep the kill ring apart from the system clipboard |
| `--key-repeat` | `D,I` (ms) or `off` | edom's own repeat of held keys outside insert state; an init file sets the same with the setting `key-repeat` (`(setopt key-repeat '(D I))`), `M-x set-key-repeat` interactively; the flag wins |
| `--no-init` | | do not load the owner's init file |
| `--init-home` | DIR | load `DIR/.edom/init.rkt` (or `DIR/Library/Application Support/edom/init.rkt`) |
| `--init-cache` | DIR | the compiled init files' cache |
| `--no-blocker` | | no content blocker |
| `--blocker-dir` | PATH | the blocker's directory |
| `--no-activate` | | do not take the keyboard at open or when raised by a second launch |
| `--invisible-window` | | never show the window; also `EDOM_TEST_INVISIBLE=1` |
| `--instance-lock` | PATH | take the one-edom lock at PATH in any run |
| `--new-frame` | | ask the running edom for another frame, else start as usual |
| `--script` | FILE | run the test steps in FILE and exit; its keys, clicks and commands answer no question only the owner answers (grants-trust R47) |
| `--script-answers` | | the `--script` steps answer the questions only the owner answers, as edom's windowed tests need; needs `--script` |
| `-h`, `--help` | | print the usage text |

A first argument `--compile-rule-list` (`web::COMPILE_RULE_LIST`) is not an option: it runs
the blocker's rule-list compiler subcommand and exits (specified in `spec/web/browser.md`).

### 3.2 Environment

| Variable | Read by | Effect |
|---|---|---|
| `HOME` | every default path | unset or empty: no default path that is under it |
| `EDOM_ROOT` | `petra::root::find_root` | the repository root for Lisp, outside a bundle or with `--dev-lisp` |
| `EDOM_DEV_LISP` | `Args::parse` | `1` acts as `--dev-lisp` |
| `EDOM_TEST_INVISIBLE` | `main` | `1` acts as `--invisible-window` |
| `EDOM_INSTANCE_LOCK` | `Args::instance_lock` | moves the owner's real run's lock |
| `EDOM_TRACE_STARTUP` | `startup_mark` | set: print `startup: PHASE at N.N ms` to stderr |
| `EDOM_TRACE_STALLS` | `app::run` | a number of ms: report main-thread stalls at least that long |
| `PATH` | `use_bundle_tools` | prefixed in a bundle (R60) |

### 3.3 Exit status

`0`: the loop ended normally, `--help`, or a second launch's request was taken. `2`: an
argument was rejected or the `--script` file could not be read or parsed. `1`: no usable GPU,
the run failed (a window or frame could not be made, a bench stalled), a script step failed, a
bench measured fewer chords than asked, or a second launch's request was not answered.

### 3.4 Commands (defined by the core, specified here for what the shell does with them)

| Command | Effect | Keys by default | Contract |
|---|---|---|---|
| `save-buffers-kill-terminal` | external | `C-x C-c`, `s-q`; `SPC q q` (evil leader) | R46 |
| `restart-edom` | external | none | R47 |
| `save-buffers-restart-edom` | external | none | R48 |
| `session-restore`, `session-restore-workspace`, `resume-automatic-saving` | (core) | none | R31, R39 |

### 3.5 Rust API (crate `edom-shell`)

- `app::run(&mut Engine, Options, Option<FrameHook>) -> Result<Report, Box<dyn Error>>`: runs
  the event loop until it ends and the after-loop steps (R50) are done.
- `keys::chord_from_key(logical, unmodified, mods) -> Option<KeyChord>`: R40 to R43.
- `startup::{Marker, choose, message}`, `panics::{install, Guard, catch, append_capped}`,
  `instance::{claim, request_for, is_url}`, `session::{load, options_without_loading,
  SessionSaver, write_atomic, default_path}`.

## 4. Behaviour

### Arguments and the run kind

- **R1.** An unknown option, an option that needs a value given none, a non-integer where a
  number is needed, a `--bench-script` that does not parse as one or more key chords, or a
  `--key-repeat` that is neither `off` nor two comma-separated integers MUST make the program
  print `edom-shell: MESSAGE` and the usage text to stderr and exit 2.
- **R2.** `--bench-script` or `--bench-interval-ms` without `--bench-keys` MUST be rejected
  as in R1. `--web-extension-apps` without `--script` MUST be rejected as in R1.
- **R3.** No arguments MUST give the plain window: every flag off, no files, no bench.
- **R4.** The default bench script MUST be `h e l l o SPC w o r l d RET` (12 chords), cycled.
- **R5.** `evil-mode` MUST be set on before the init files run, unless `--emacs` or
  `--bench-keys` was given; the init files may change it.
- **R6.** A measured run, or a run with `--no-session`, MUST have no session, even with
  `--session-file`. Otherwise the session is `--session-file` or the default
  `DATA/session.sexp`. Undo histories (`undo-history/`), picks (`picks`) and the input
  method cache MUST be beside the session file and absent without a session.
- **R7.** These paths MUST be, in a plain run, the given flag's value or the default under
  the data directory; in a measured run, the flag's value or none:
  trust file (`--trust-file`, `DATA/trust`), package directory (`--package-dir`,
  `DATA/packages`), history (`--history-file`, `DATA/history`), blocker (`--blocker-dir`,
  `DATA/blocker`), terminal daemon (`--ptyd-dir`, `DATA/ptyd`), downloads
  (`--downloads-dir`, `~/Downloads`). `--no-blocker` and `--no-web` MUST remove the blocker
  and `--no-ptyd` the daemon whatever else is given.
- **R8.** Grants (`DATA/grants`), themes (`DATA/themes`, read only) and the editor's user
  data directory (`DATA`) MUST exist only in a plain run; no flag names them.
- **R9.** The init home MUST be none with `--no-lisp` or `--no-init`; else `--init-home`;
  else none in a measured run; else `HOME`. The init cache MUST be `--init-cache`, else none
  with `--init-home` or in a measured run, else `~/Library/Caches/edom/init`. The init
  digest record MUST be `DATA/init.rkt.digest` and only when there is no `--init-home` and
  the run is not measured.
- **R10.** The one-edom lock MUST be taken at `--instance-lock` when given; otherwise not in
  a measured run nor with `--session-file` or `--web-dir`; otherwise at
  `$EDOM_INSTANCE_LOCK` if set, else `DATA/instance.lock`.
- **R11.** The cookie jars MUST be opened with the Keychain's key only in a run that is not
  measured, has no `--web-inspectable`, no `--web-extension-apps` and no `--dev-lisp`; any
  other run MUST keep cookies in memory unless it has `--web-test-key`. `--web-ephemeral`
  and `--no-web` MUST keep them in memory. The default profile's site data MUST be kept
  only when there is a web directory and the run is plain or has `--web-keep-site-data`.
  (Detail in `spec/web/browser.md`.)
- **R12.** The core's secrets MUST be kept in the Keychain only under R11's conditions for
  the Keychain key; otherwise in memory.
- **R13.** The system clipboard MUST be shared only when there is no `--no-clipboard` and
  the run is not measured. The system spell checker MUST be used except with `--bench-keys`
  or `--script`. The editor server (`edom-edit`) MUST be started except with
  `--bench-keys`. Remote control's directory MUST be set only when this run holds the
  one-edom lock.
- **R14.** Every directory the shell makes for state (the session's directory, the data
  directory, the trust file's, the history's, the picks') MUST be created if missing and
  set to mode 0700; failure is said on stderr and is not fatal.

### Start

- **R15.** `main` MUST, in this order: install the panic log (R33); prefix `PATH` (R60);
  run the rule-list subcommand if it is the first argument; parse the arguments (R1);
  print the usage text to stdout and exit 0 for `--help`; take or hand over the one-edom
  lock (R23; nothing before it reads or writes edom's state, and the subcommand, which a
  running edom spawns, takes no lock: decision 0036 as clarified); read the `--script` file; begin the start marker (R27); decide safe mode
  (R29); find and check the owner's init files (unless R30 leaves them out); spawn the Lisp
  runtime without waiting; make the renderer; make the editor and finish the Lisp
  handshake; configure the editor from the run kind; open command-line files when there is
  no session; run the event loop.
- **R16.** With no usable GPU, `Renderer::try_new` fails and the program MUST print the
  error and exit 1 without opening a window.
- **R17.** When the Lisp root cannot be found or the runtime cannot be started or its
  handshake fails, the program MUST go on without Lisp and MUST set the echo area to
  `Running without Lisp (no init, no Lisp commands): REASON`.
- **R18.** The Lisp root MUST be, inside a bundle whose `Contents/Resources` holds
  `lisp/runtime` and without `--dev-lisp`, that `Contents/Resources`; otherwise
  `$EDOM_ROOT` if set and non-empty; otherwise the nearest ancestor of the executable that
  holds `lisp/runtime`. The working directory MUST NOT be searched.
- **R19.** The editor MUST be made, before the packages compiled in are registered, with
  its `noninteractive` flag (the run is measured), its user data directory and its trust
  file; then the packages are registered, the themes directory is set, and evil is set (R5).
- **R20.** When an owner init file is found, the echo area and stderr MUST say
  `Init: ~/PATH` (with ` (there is no ~/.edom/init.rkt)` for the fallback location, or
  ` (in DIR)` when its directory differs from where it was found); when one is refused,
  `init.rkt was not loaded: WHY`.
- **R21.** Without a session, files named on the command line MUST be opened before the
  loop starts and URLs once the window exists; with a session, both MUST be opened after the
  session is restored, in the order given, the last shown; URLs through
  `browse-url-new-buffer`.
- **R22.** The first window MUST open at 900 by 600 logical pixels, titled `edom 𐤀𐤃𐤌`;
  after the session is restored it MUST be moved and sized to the focused frame's saved
  place, except in an invisible run or a bench run.

### One edom (decision 0036)

- **R23.** With a lock path (R10) the shell MUST open or create the lock file with mode
  0600 (its directory 0700 if made) and try an exclusive `flock` on it. Taken: the file is
  emptied and held until the process exits. Not taken: the shell reads the first line of
  the file as the holder's editor-server socket and sends it the request; it retries every
  50 ms for up to `FORWARD_TIMEOUT` (10 s), and takes the lock if the holder lets it go
  meanwhile.
- **R24.** A request taken MUST end the second launch with exit 0 and the stderr line
  `edom-shell: edom is running already; it was handed this request`, having read or written
  no state of its own (no session, marker or data directory). No answer within the timeout
  MUST exit 1 with `edom-shell: another edom is running but did not answer: LAST-ERROR`.
  A lock file that cannot be opened or locked MUST let the run go on unlocked, saying
  `edom-shell: running without the one-edom lock: WHY`.
- **R25.** The request MUST carry each file argument made absolute against the second
  launch's working directory, each URL argument as given, and `frame: true` when
  `--new-frame` was given. A run that takes the lock ignores `--new-frame`.
- **R26.** The holder MUST write its editor server's socket path and a newline into the lock
  file once the server listens; if the server is not running it MUST say on stderr that a
  second launch cannot hand its files over. When the editor asks to be raised, the shell
  MUST unhide and activate the application and un-minimize, show and focus the focused
  frame's window, unless `--no-activate` or invisible.

### The start marker and safe mode (SHELL-0003)

- **R27.** Only a run with a session has a marker, at `starting` beside the session file.
  At begin the shell MUST read any existing marker, then write its own with phase `init`
  and count one more than the last marker's count (1 if none). It MUST rewrite the marker
  with phase `restore` before restoring the session and `drawing` after. When the first
  frame has been rendered to the surface, whether presented or built for an occluded
  window, it MUST rewrite it with phase `running` and remove it 30 s later or at a quit,
  whichever comes first (R104; third round, 2026-11-22).
- **R28.** An existing marker that is unreadable (other than not found) or does not parse
  MUST count as a last start stopped at `init` with count 1.
- **R29.** Safe mode MUST be chosen when a marker was found (reason `The last start` or
  `The last N starts`, then ` did not reach the first frame (stopped while DOING)`, DOING
  being `loading the init files`, `restoring the session` or `drawing its first frame`);
  else for `--safe` (`--safe was given`); else when Option is held at launch in a run with a
  session and still held once the init files have loaded (`Option was held at launch`): a
  shortcut with Option in it that starts edom (alt-c) has let go by then.
- **R30.** The owner's init files MUST be left out exactly when the last start stopped at
  phase `init`.
- **R31.** In safe mode the session file MUST NOT be read, and MUST NOT be saved over while
  idle or at quit until the session has been restored (`session-restore`); files on the
  command line are still opened.
- **R32.** The echo area at a safe start MUST be `Safe mode: WHY. The session was not
  restored[; the init files were not loaded either]: M-x session-restore brings it back
  (session-restore-workspace, one workspace at a time)`, and stderr MUST say
  `edom-shell: safe mode: WHY`.

### Panics (SHELL-0001, SHELL-0002)

- **R33.** Every panic MUST be appended to `~/Library/Logs/edom/edom-shell.log`
  (without an absolute `HOME`, `$TMPDIR/edom-logs/edom-shell.log` as R70 says) as a record starting
  `--- panic at unix time SECONDS on thread NAME, in PLACE`, PLACE being `SITE at FILE:LINE:COL`
  (the thread's name outside a site). The first panic of a place MUST carry a backtrace;
  panics 2 to 100 of a place one record each without; after that only every hundredth.
- **R34.** The log MUST stay at or under 1 MiB (1,048,576 bytes): a record that would take
  it past the limit first renames it to `edom-shell.log.1` (replacing an older one); a
  record larger than the limit is cut to the limit.
- **R35.** A panic inside a guarded site MUST be written by the thread `edom-panic-log`
  through a queue of 256 records; a record that finds the queue full is dropped and counted,
  and the next written record says how many were dropped. A panic outside a guarded site
  MUST be written before the hook returns. The default hook's stderr report MUST appear only
  for the first panic of a place.
- **R36.** Every `ApplicationHandler` method and, separately, each part of the clock
  (engine deadline, session save, auto-save, held-key repeat, script), the session's
  restore, and each after-loop step (R50) MUST run in a guarded site: a panic there is
  caught and the loop goes on. The site of a nested guard MUST be restored when it ends.
- **R37.** A caught panic MUST pause automatic saving (`Editor::pause_saving`) and set the
  echo area to `edom hit an internal error handling a SITE; it was logged to LOG, which can
  hold text from your buffers: read it before you share it. Automatic saving is paused: M-x resume-automatic-saving goes on, M-x save-buffers-restart-edom saves
  every buffer and restarts`; a panic in `key` or `key repeat` MUST stop the held key's
  repeat; a redraw MUST be requested unless the site was `redraw`.
- **R38.** The fifth caught panic within 10 s (any sites) MUST put the shell in degraded
  mode, once until the owner goes on. In degraded mode every frame MUST draw only the notice
  (from an editor of its own, saying the panic count and the log path); key presses other
  than `s`, `c`, `q` MUST be ignored; frames MUST NOT be opened or closed; the close button
  quits. `s` saves every modified file buffer and restarts, or, if any fail, shows `Not
  saved: ...` and stays; `c` leaves degraded mode with the recent panics forgotten (saving
  stays paused); `q` quits. If drawing the notice panics, nothing more MUST be drawn and each
  window's title MUST become `edom hit repeated internal errors: press s, c or q`.
- **R39.** While saving is paused the session MUST NOT be saved while idle, and the quit
  MUST write it to `SESSION.unsaved-SECONDS` beside the file instead (keeping the newest 3
  such files); a session that cannot be taken is not written.
  `resume-automatic-saving` resumes saving.

### Input

- **R40.** Each winit key press or release MUST be turned into at most one chord by
  `chord_from_key`, with Control `C-`, Option `M-`, Command `s-`, Shift `S-` and the rules of
  `petra::keys::chord_from_parts`; a key that is a bare modifier, a dead key without Option,
  a key producing more or fewer than one character, Caps Lock, F13 and above, or a media key
  MUST produce none. Synthetic key events (`is_synthetic`) MUST be ignored.
- **R41.** The shell MUST NOT insert text itself: every chord goes to `Engine::key_at`. IME
  and dead-key composition are not handled.
- **R42.** Windows MUST be made with `OptionAsAlt::Both`; when Option is held and the
  layout reports a non-ASCII character whose unmodified key is ASCII, the unmodified key MUST
  be used (`M-x` for Option-x reported as `≈`), with Shift kept as `S-` when the shifted
  character is not ASCII (`M-S-,`).
- **R43.** The application MUST have no default menu, so that Command chords (`s-h`, `s-q`,
  `s-H`, ...) reach the keymap rather than AppKit's key equivalents.
- **R44.** With a key repeat setting, a press that is not a system repeat MUST start edom's
  own repeat when the editor allows it for that chord (`Editor::held_key_repeat`); while a
  chord is held the system's repeats of the same chord MUST be dropped; the first repeat is
  due `delay` after the press, each next one `interval` after the last but at least
  `interval / 2` after the moment it was sent; the repeat MUST stop when the key is released
  (the same physical key, or the same key without modifiers when the physical key is
  unknown), when the window loses the keyboard, or when the editor no longer allows it.
- **R45.** Keys a window manager takes before AppKit delivers them never reach edom. With
  the owner's aerospace these include `alt-c` (it runs `edom-shell --new-frame`, WIN-0019)
  and `alt-q` (closes the window, decision 0048). The shell does nothing about them.

### Quitting

- **R46.** `save-buffers-kill-terminal` MUST first wait for saves being written, then, if
  any file buffer is modified or a fileless buffer's text is over the session's text limit
  (256 KiB), ask `LOSSES; quit anyway? (yes or no) `, LOSSES being `1 buffer has unsaved
  changes` or `N buffers have unsaved changes` and/or `NAME is over 256 KiB and comes back
  empty` (several: `A, B are over 256 KiB each and come back empty`), joined by `, and `. A
  yes, or no losses, MUST request the quit; anything else MUST NOT.
- **R47.** `restart-edom` MUST ask as R46 with `restart` for `quit` and request a quit that
  is a restart.
- **R48.** `save-buffers-restart-edom` MUST save every modified file buffer without
  questions, each on its own (a panic in one counts as its failure); all saved: request a
  restart; otherwise say `Not restarted; not saved: ...` and not restart.
- **R126.** A restart of an edom running from an app bundle NAME.app MUST, once the old
  process has exited and before the bundle is opened again, move a bundle NAME-next.app
  beside it into its place when there is one, putting the old bundle back if that move
  fails. `scripts/make-app.sh` MUST build into NAME-next.app while an edom runs from
  NAME.app, and otherwise in place, removing a NAME-next.app left from before.
- **R49.** The last frame's close button MUST run `save-buffers-kill-terminal` (R46: it
  asks about unsaved changes, and its quit ends the loop as below), except in degraded mode,
  where it ends the loop at once (R38); the close button of one of several frames MUST
  delete that frame only (its workspace stays) (SHELL-0004).
  A quit requested by a command MUST end the loop at the next `about_to_wait`, also when
  that handler panicked.
- **R50.** After the loop the shell MUST, each step in its own guard and in this order:
  stop `caffeinate`; finish the session (R39 or a save over the file, waiting for the
  writer); flush the history and the picks; finish saves still being written; flush the undo
  histories. Then it removes its private editor-server directory, releases the lock, and,
  for a restart, starts edom again (R51). The loop MUST NOT end while the web host says its
  cookies are not yet saved; it looks again every 10 ms.
- **R51.** A restart MUST spawn `/bin/sh` that waits for this process's pid to exit (polling
  every 0.1 s) and then runs `/usr/bin/open BUNDLE` when the executable is inside an `.app`,
  else the executable with the same arguments.
### Frames, pointer and window events

- **R52.** Each frame's OS window MUST be opened at its saved rect when known, else at the
  default size; a frame whose window cannot be opened MUST be deleted from the editor. At the
  end of each loop turn the shell MUST open windows for new frames, close those of deleted
  frames, and focus the window of a frame the editor asked to focus (when activating is
  allowed). A window gaining the keyboard MUST make its frame the focused one. Window moves
  and resizes MUST be reported to the editor as the frame's screen rect in points.
- **R53.** Without `--titlebar` the window MUST be borderless (no title bar and no
  buttons, so macOS draws its corners square), resizable and minimisable, and not movable
  by its background; nothing is over its content, so the top-left window's text starts at
  the top. `title_bar_inset(over, full, scale)` MUST be `round(28 × scale)` physical pixels
  when buttons are over the content, and 0 when they are not, in full screen, or with a
  non-finite or non-positive scale. A press in that strip above the top-left window MUST
  drag the window.
- **R54.** A left press MUST, in order of precedence, take a window border under the
  pointer, drag the OS window from the title strip, or click at the point; a drag with the
  button held MUST select text; the mouse's Back and Forward buttons MUST run
  `evil-jump-backward` and `evil-jump-forward`.
- **R55.** Wheel and trackpad events MUST go to the engine at the pointer (lines or pixels);
  while trackpad pixel scrolling goes on in an immediate-present run, every surface MUST
  present with vsync until 150 ms after the last event (60 ms after a gesture's end or
  cancel), then go back.
- **R56.** A scale change MUST take effect at that window's next frame. With theme choice
  `light` or `dark` every window MUST be given that appearance; with `auto` none, and system
  appearance changes MUST then be passed to the editor.
- **R57.** An invisible run MUST never order a window on screen, activate the application
  or show a Dock icon (activation policy Prohibited).
- **R58.** The loop MUST sleep until an event or the earliest deadline among the engine's,
  the session save, scroll pacing, the web host's, auto-save, the held key's repeat, the
  bench and a running script (every 5 ms); with none it waits indefinitely.
- **R59.** Links and files other applications send as Apple events (`GURL`, `odoc`) MUST be
  received from before the loop starts (not in a bench run) and handed to the editor
  (`Editor::open_from_system`) only after the session is restored.

### The application bundle

- **R60.** At start, when the executable is inside a bundle whose `Contents/Resources`
  holds `lisp/runtime` and a non-empty `tools-path` file, `PATH` MUST become
  `TOOLS:$PATH`, or `TOOLS:/usr/bin:/bin:/usr/sbin:/sbin` when `PATH` is unset or empty.
- **R61.** `scripts/make-app.sh` MUST produce `target/edom.app` holding, in
  `Contents/MacOS`, `edom-shell`, `edom-edit`, `edom-ctl` and `edom-ptyd`; in
  `Contents/Resources`, the compiled Lisp (`lisp/`, read-only), `tools-path` (the
  directories of `racket`, and of `rg`, `helia` and `jj` if found, the per-user nix
  profile's `jj` first), `LICENSE`, `NOTICE`,
  `THIRD-PARTY-LICENSES` and `edom.icns`; and an `Info.plist` with bundle identifier
  `$EDOM_BUNDLE_ID` (default `dev.edom.app`), `LSEnvironment` `PATH` (and `EDOM_ROOT`,
  `EDOM_DEV_LISP=1` for `--dev-lisp`), the folder usage descriptions, URL types `http` and
  `https` (Viewer), document types `public.html`, `public.xhtml` (Viewer, Default),
  `com.adobe.pdf` (Viewer, Alternate), `public.plain-text`, `public.source-code` (Editor,
  Alternate), and no camera, microphone or location usage description.
- **R62.** Every executable in the bundle MUST be signed with the hardened runtime, with no
  entitlement, and MUST load no library from `/nix/store`. `make-app.sh` MUST refuse to
  replace a bundle with another identifier unless `EDOM_BUNDLE_ID` is set.
- **R63.** `edom-shell` MUST look for `edom-edit` and `edom-ptyd` beside its own executable;
  without `edom-edit` the editor server still runs but terminals' `EDITOR` is left as it is;
  without `edom-ptyd` terminals end with edom. Each absence is said on stderr.

- **R65.** At a start the echo area MUST be given, in this order, each also logged in
  `*Messages*`: the init files' message (R20), then the Lisp failure of R17, then the safe
  mode message of R32, so that in safe mode the safe mode message is what the echo area
  shows whatever else failed (SHELL-0004).

### Bench output

- **R64.** A bench run MUST print one JSON object on stdout with `bench`
  (`keystroke-to-present`), `keys`, `script`, `lisp`, `adapter`, `present_mode`,
  `refresh_hz` (or `null`), `width`, `height`, `scale` and, for input-to-present (no
  prefix), `gpu_done_`, `queue_`, `scene_`, `submit_`, `acquire_` and `present_`, the fields
  `count`, `min_us`, `p50_us`, `p90_us`, `p99_us`, `max_us`, `mean_us` (nearest rank).
  Strings MUST be escaped (`"`, `\`, controls as `\u00XX`). The bench MUST fail if no frame
  is presented within 5 s. (The measured interval and the target are in
  `spec/engine/rendering.md`.)

### Bounds on what the shell is given

- **R66.** Numeric option values MUST be bounded, and a value past its bound rejected as in
  R1 (exit 2): `--exit-after-ms` and `--bench-interval-ms` at most 86,400,000 (one day);
  `--bench-keys` at most 10,000,000; `--key-repeat D,I` with D in 1..=10,000 and I in
  1..=1,000 ms. Every instant the shell computes from a flag, a setting or a deadline
  (`started + exit_after`, `now + interval`, a held key's `at + delay`, `at + interval`)
  MUST be computed without overflow (`Instant::checked_add`); an overflow is no deadline,
  never a panic.
- **R67.** Whatever its source (R66's flag or the setting `key-repeat`), edom's own repeat
  MUST send at most one chord per `interval` and never more than 1,000 chords per second; a
  repeat with interval 0 MUST be treated as 1 ms.
- **R68.** An environment variable read as a number (`EDOM_TRACE_STALLS`) that is not a
  finite number in 0..=60,000 MUST be ignored, never panic.
- **R69.** Every default path derived from `HOME` (R7 to R9, R11's legacy home, the
  extension applications' `~/Applications`, the downloads, the panic log) MUST be absolute:
  a `HOME` that is unset, empty or relative MUST give none of them. In particular no init
  file, download directory or log is ever looked for or written relative to the working
  directory.

### The panic log as a file (SHELL-0001, SHELL-0002)

- **R70.** The panic log and its `.1` MUST be created with mode 0600 in a directory created
  with mode 0700, opened without following a symbolic link at the last component
  (`O_NOFOLLOW`), and appended only to a regular file owned by the user; anything else
  there means no log for this run (said once on stderr). Without an absolute `HOME`
  (R69) the log MUST be in the per-user temporary directory (`$TMPDIR` when it is
  absolute, a directory, owned by the user and mode 0700), never in a directory other
  users may write such as `/tmp`. This supersedes R33's `/tmp` path.
- **R71.** A panic record MUST hold at most 64 KiB of text before its backtrace (the
  message cut at a character boundary, ending `...`); the per-place counts MUST be kept for
  at most 4,096 places, panics at further places being counted under one place `other`.

### Degraded mode, completed (SHELL-0002)

- **R72.** Entering degraded mode MUST stop the held key's repeat (R44) whatever the site;
  while degraded, no chord from the keyboard, the held-key clock or a pointer MUST reach the
  editor (`Engine::key_at`, clicks, wheel), only R38's `s`, `c`, `q` to the notice. Key
  releases and `Focused(false)` MUST still release held keys.
- **R73.** In degraded mode the clock (engine deadline, auto-save, the session save, which
  is paused), Lisp messages, web views' reports and open requests MUST go on being handled;
  frames the editor makes or deletes meanwhile get or lose windows only after `c` (R38). A
  panic in any of them counts toward R38 as usual.
- **R74.** Drawing the notice MUST count as failed (R38's last sentence: titles say what to
  press, nothing more is drawn) when it returns an error as well as when it panics.
- **R75.** Saving (`s`, `save-buffers-restart-edom`), quitting and the after-loop steps
  (R50) MUST NOT depend on drawing: they MUST work with no frame drawable (GPU errors,
  device loss, every surface failing).

### Frame errors (the shell's side of `spec/engine/rendering.md` §6)

- **R76.** In a plain run, a `RenderError` from drawing a frame (`Engine::render_to_surface`)
  MUST NOT end the run. It MUST be said on stderr (`cannot draw a frame: ERROR`, once per
  distinct message per minute) and counted as a caught failure at site `redraw`: R37's
  pause and echo area, R38's count toward degraded mode, and no redraw requested for that
  window until an event other than its own redraw asks for one (no loop at frame rate). A
  window that cannot be opened MUST leave its frame deleted (R52) and the run going, also
  for the first window once the session has been restored. Only a measured run MAY end
  with exit 1 on a render error. Device loss is such an error on every frame; the shell
  SHOULD then make a new renderer and surfaces, and until it does R76 and R75 hold.

### Window geometry from the session

- **R77.** A saved frame rect MUST be brought onto a connected display before a window is
  opened or moved there (R22, R52): as `spec/core/session.md#R45` says, at least the
  smallest frame, at most the display's size, and centred on the main display when its
  corner is on none (`onto_screen`, for the first window and every other). A window's drawing area in physical pixels over the GPU's maximum texture size
  is drawn as rendering R33 says, and its errors are R76's, never the run's end.

### Start marker, completed (SHELL-0003)

- **R78.** A start that ends before its first frame (a quit, a failure, a crash, an
  `--exit-after-ms` that came first) MUST leave its marker, so the next start is safe
  (R29). A marker that cannot be written MUST be said on stderr and the start goes on. The
  count MUST saturate at 4,294,967,295. At most 4 KiB of an existing marker MUST be read; a
  longer one counts as unparsable (R28).
- **R79.** The marker and the session file MUST be written with the core's private writer
  (`FileAccess::write_private`): a new temporary file beside the target created
  exclusively (`O_EXCL`; a link or file there is never followed or truncated), mode 0600,
  flushed with the directory, then renamed over the target.

### The session file, as the shell saves it (FILES-0017, WS-0014)

- **R80.** A session file written by a newer version MUST never be written over; a file
  that cannot be read or understood MUST be moved aside (`NAME.broken-TIME`) before its
  name is saved over; before the file is replaced it MUST be kept as `NAME.bak.1` (older
  ones moving to `.bak.2`, `.bak.3`) at the first save of a run, once an hour, and whenever
  the new session is less than half the old; of sessions queued while a write is under way
  only the newest MUST be written.
- **R81.** If the session's writer thread has stopped (it panicked), the next save MUST
  start a new one and say so on stderr; a run MUST NOT go on, or quit, with its session
  silently unsaved.

### Quitting, completed

- **R82.** Once a quit is requested (R49; a command, degraded `s` or `q`, the close button
  in degraded mode, a script's end, `--exit-after-ms`), no key, pointer or wheel event MUST
  reach the editor. The loop then waits only for the web views' cookies (R50), at most
  `QUIT_WAIT` (3 s); past it the jars keep their last save and stderr says `the cookies of
  PROFILES did not come in time; their jars keep the last save`.
- **R83.** The after-loop steps of R50 MUST be, in order: stop `caffeinate`; finish the
  session; flush the history; flush the picks; flush the minibuffer histories
  (`savehist`); finish saves still being written; flush the undo histories. The `exiting`
  handler MUST run in a guarded site (site `exit`).

### One edom, hardened (decision 0036, SEC-0111)

- **R84.** A second launch MUST read at most 4 KiB of the lock file and use its first line
  only if it is an absolute path. It MUST send its request only when the token file beside
  that socket is a regular file, not a link, owned by the user, with no group or other
  permission bits, holding 1 to 128 bytes after trimming (`read_edit_server_token`);
  otherwise it waits as if no socket were written (R23).
- **R85.** The holder's editor server MUST take an open request only with its token
  (compared in constant time), as one line of at most 64 KiB (`EDIT_REQUEST_LIMIT`), whose
  `files` are absolute paths, whose `urls` start `http://` or `https://` (ASCII
  case-insensitive) and whose `frame` is a boolean; anything else is answered `{"ok":
  false, "message": ...}` and opens nothing. A second launch whose request is refused
  retries until R23's timeout and then exits 1 with the refusal as LAST-ERROR.
- **R86.** The editor-server directory's name is not secret: what protects it is creation
  with `mkdir(0700)` that fails on any existing entry, in the per-user `$TMPDIR`; an
  existing entry of the name MUST never be used. The lasting `$TMPDIR/edom-edit` MUST be
  used only when it is a directory, not a link, owned by the user, with no group or other
  permission bits (`edom_terminal::ptyd::check_private`), and no other edom answers on its
  socket.

### Other applications (WV-0057, SEC-0079)

- **R87.** Open requests from Apple events MUST be bounded at every stage: at most 1,024
  requests wait before the loop takes them (`edom_webview::open::QUEUE_LIMIT`; newer ones
  are dropped); one `odoc` event is read for at most 1,024 items; a `GURL` URL over 64 KiB
  is dropped; the editor keeps at most 1,024 items waiting (`WAITING_LIMIT`) and says how
  many it dropped; more than 5 items within 10 s (`SYSTEM_OPEN_BURST`,
  `SYSTEM_OPEN_WINDOW`) open only after a typed `yes`; nothing opens while a prompt is
  open. Only `http:`/`https:` URLs (as `url::Url` parses them) and absolute paths open.
- **R88.** The OS window's title MUST be R22's fixed text, or degraded mode's (R38); no
  buffer, page, file name, init file or other application MUST set it.

### The safety states, stated once (SHELL-0001 to SHELL-0004; second pass, 2026-11-21)

- **R89.** This is the one statement of how a run protects its work when something goes
  wrong; other specifications cite `spec/shell/app#R89` rather than restate it. A run is
  in any combination of four states:
  - *safe mode* (entered only at start, R29; what it holds is `spec/core/session.md` R22,
    R24, R34: the session file and nothing else);
  - *saving paused* (entered by a caught panic, R37, or a frame error counted as one,
    R76; what it holds is `spec/core/session.md` R21: the session while idle, the quit's
    save over the file, R39, and undo histories; auto-save goes on);
  - *degraded* (entered by R38's fifth failure in 10 s; what reaches the editor is R72
    and R73, what is drawn R38 and R74, what still works R75);
  - *quitting* (entered by R49 or R82; no input reaches the editor, R82).

  Degraded implies saving paused; neither ends the other. Safe mode and saving paused end
  only by `session-restore` (safe mode only) or `resume-automatic-saving`, both
  `external` commands: a guarded package can never run them (`spec/security/principals.md`),
  remote control only after asking (decision 0070), and no timer, hook or page ends
  either state by itself. Degraded ends only by R38's `c`, `s` or `q` typed at the
  keyboard: the keys of a script, remote control or `edom-ctl` are not those keys. A
  start after a run that ended degraded or paused is not in safe mode unless R29 says so:
  a run whose first frame was never drawn leaves its marker (R78) and the next is safe.
  The engine's part (what a `RenderError` is, device loss, the notice drawn from another
  editor: `Engine::render_editor_to_surface`) is `spec/engine/rendering.md` §6; the
  session's file handling in each state is `spec/core/session.md` R19 to R24.

### What the shell writes to standard error, and panics outside a site

- **R90.** No write to standard error or standard output by the shell MUST be able to
  panic or end the run: a closed, full or broken stderr (a pipe whose reader has gone, a
  terminal that was closed: `EPIPE`, `EIO`) MUST make the message be dropped. Rust's
  `eprintln!` and `println!` panic on such an error, so they MUST NOT be used for
  messages after the event loop starts; the bench's JSON (R64) is written once at the end
  and its failure is exit 1.
- **R91.** Code that runs outside a guarded site (R36) while the loop runs (`App::caught`,
  `notice_cannot_be_drawn`, the part of `about_to_wait` after its guard) MUST NOT panic.
  Should a panic escape a handler all the same, or `run_app` return an error, the
  after-loop steps of R83 MUST still run, each in its own guard, before the panic goes on
  or the error is returned.

### Start, each part guarded

- **R92.** The steps `resume` takes once (the first window, the web host and its
  cookies, extensions and blocker, the grants, trust and package files, the init file's
  digest, the session's restore, the files and URLs named on the command line, making
  open requests deliverable, R59) MUST each run in a guarded site of their own: a panic
  in one MUST NOT leave a later one undone. In particular a panic while setting up the web
  host or opening a command-line file MUST NOT leave the run without a session saver (its
  session then neither saved nor kept), without its trust file (nothing ever trusted:
  `wait_for_trust_file` never ends), or with other applications' open requests waiting
  for the rest of the run.

### Runs without the lock, and test flags in the owner's run

- **R93.** A run that holds no one-edom lock (R10: a measured run, `--session-file`,
  `--web-dir`, or a lock that could not be taken, R24) MUST NOT read or write any file at a
  default path under the data directory: the session and its marker, picks, histories and
  undo histories (R6), the trust, grants, history, blocker, terminal daemon and package
  paths (R7, R8), the web directory and its sealed files (R11), the themes and the init
  digest record (R8, R9). Each comes from its flag or is none for the run. Two edoms that
  share any of these files overwrite each other's (decision 0036). A lock that could not be
  taken (R24's `Unlocked`) MAY go on with the default paths, as R24 says, since it is the
  owner's real run.
- **R94.** `--web-test-key` MUST be rejected as in R1 unless `--web-dir` is given: a test
  key MUST never open, seal or set aside the default web directory's jars, nor the files
  sealed with the cookie key there (the grants, trust and extension files, the init digest,
  SEC-0066, SEC-0072, SEC-0109), which do not open with another key and would be moved
  aside and replaced by files sealed with the test key.
- **R95.** `--init-home` and `--init-cache` choose the Lisp that runs as the owner,
  unguarded (the init files, and their compiled forms looked up by digest, decision 0052),
  as `--dev-lisp` does: a run given either MUST be treated as handed over for R11 and R12
  (no Keychain key for the jars, the core's secrets in memory). (The owner's real run, with
  `~/.edom` linked wherever he keeps it, needs neither flag.)

### Arguments, completed

- **R96.** A flag that takes no value given one inline (`--safe=no`, `--no-session=0`)
  MUST be rejected as in R1, never taken as the flag. A flag whose value is a path
  (`--session-file`, `--web-dir`, `--trust-file`, `--package-dir`, `--downloads-dir`,
  `--history-file`, `--blocker-dir`, `--ptyd-dir`, `--instance-lock`, `--init-home`,
  `--init-cache`, `--script`, `--web-extension-apps`) given an empty value MUST be rejected
  as in R1.
- **R97.** A second launch whose working directory cannot be read MUST refuse its relative
  file arguments (`edom-shell: NAME: the working directory is unknown`) rather than make them
  absolute against `/`; URLs and absolute paths are still handed over. A first launch opens
  them as the core's `open_file` resolves them.
- **R98.** The key repeat MUST take the same ranges whether set by `--key-repeat`, the
  setting `key-repeat` or `M-x set-key-repeat`: delay 1 to 10,000 ms and interval 1 to
  1,000 ms; anything else is refused as each source refuses a bad value.

### Saving without questions (R38's `s`, R48)

- **R99.** `save-buffers-restart-edom` and degraded mode's `s` save without questions, but
  MUST NOT write over a file that changed on disk since its buffer read or saved it
  (`spec/core/files.md` R16's test): such a buffer is not saved and counts as a failure,
  `NAME: changed on disk since visited; not written over`, so the restart does not happen
  (R48; degraded mode stays, R38) and the owner decides. Every other buffer is still saved.

### Safe mode's session file

- **R100.** A run in safe mode has not read its session file (R31), so before its first
  save over that file (after `resume-automatic-saving`; `session-restore` reads the file
  itself) it MUST look at the file as a load does (`spec/core/session.md` R12, R14, R20): a
  file from a newer version is never written over, and one that cannot be understood is
  moved aside first. The same holds for the saver made after a session restore that
  panicked (R36).

### Window geometry, completed

- **R101.** When winit reports no display at all (a closed lid with no screen, a display
  being reconfigured), a saved rect MUST NOT be used for the size: the window opens at R22's
  default size, at the saved position if any, and R77 applies at the next move.

### One edom, completed

- **R102.** A second launch MUST give up within `FORWARD_TIMEOUT` (10 s) of starting in all,
  a holder that accepts the connection and never answers included: each attempt's read and
  write deadline is the time left, not a fresh 10 s. The token file MUST be read for at most
  129 bytes.
- **R103.** The lock file MUST be opened without following a link at its last component
  (`O_NOFOLLOW`) and used only when it is a regular file owned by the user; an existing one
  with group or other permission bits MUST be made 0600. Anything else is R24's `Unlocked`
  with the reason. (A lock path given by `--instance-lock` or `$EDOM_INSTANCE_LOCK` may be in
  a directory others can write; taking the lock empties the file, R23.)

### Crashes after the first frame

- **R104.** A run that ends without the after-loop steps (an abort, a signal, a panic that
  escaped, R91) within 30 s of its first frame SHOULD count as a start that did not finish,
  so that a session that brings edom down a moment after it is drawn (a page, a terminal,
  a timer of the init files) leads to safe mode at the next start rather than a crash at
  every start. The marker would then be removed 30 s after the first frame, or at a quit,
  whichever comes first, with the phase `running`.

### The pasteboard (`spec/input/emacs-editing.md` R29)

- **R105.** The shell MUST look at the system pasteboard only before handing a chord to the
  engine and only when its change count moved; text over 16,777,216 UTF-16 code units
  (`MAX_PASTED`) MUST be ignored, never copied; an item marked concealed, transient or
  auto-generated is handed over marked. In a run without the shared clipboard (R13) the
  pasteboard is neither read nor written.

### Hardening, third pass (2026-11-22)

Quits the system asks for, and signals:

- **R106.** A quit macOS asks for (logging out, shutting down or restarting, a software
  update's restart, the Dock icon's Quit, Activity Monitor's Quit, `osascript -e 'quit app
  "edom"'`: each is `-[NSApplication terminate:]`, which calls `exit` once
  `applicationWillTerminate:` returns) MUST NOT end the process before the after-loop steps
  of R50 and R83 have run: the session finished, the history, picks and minibuffer
  histories flushed, the saves being written finished, the undo histories flushed. While a
  buffer holds unsaved changes or unsaved work (`spec/core/files.md` R83), the shell MUST
  answer `applicationShouldTerminate:` with `NSTerminateLater` and ask as R46 does; a "no"
  answers `replyToApplicationShouldTerminate: NO` (macOS then says edom stopped the log
  out). Before asking, every modified file buffer MUST be auto-saved (`spec/core/files.md`
  R44; not the files R45 keeps no auto-save of), so that a log out that times out the question loses nothing typed (D32).
- **R107.** `SIGTERM`, `SIGHUP` (the terminal edom was started from was closed) and
  `SIGINT` MUST request a quit without questions: every modified buffer auto-saved, then
  R50's after-loop steps, then exit status 0 (`SIGINT` 130). The handler MUST only set a
  flag and wake the loop (an async-signal-safe write to a pipe or winit's proxy), never run
  the steps itself. A second such signal while the steps run MUST NOT end them early
  (`SIGKILL` alone does) (D33).

Standard error, completed:

- **R108.** R90 holds for the whole process, not only `shell/src`: no crate linked into the
  shell (`edom_core`, `petra`, `edom-webview`, `edom-lisp-host`, `edom-syntax`,
  `edom-terminal`, the packages) MAY write a message with `eprintln!` or `println!` on a
  thread that runs while the loop runs. In particular a thread that drains a child's output
  (the Lisp runtime's stdout and stderr, `lisp-host`'s `forward`) MUST go on reading after
  stderr breaks, dropping the lines: a forwarder that panics leaves the child's pipe
  undrained, and the child blocks at its next write once the pipe's 64 KiB are full (the
  Lisp runtime then answers nothing). A background writer (auto-save, history, undo
  histories) that cannot say its failure MUST still report it as its rule says (D34).
- **R109.** A message to standard error MUST NOT block the editor's thread. A pipe whose
  reader neither reads nor closes it (a launcher that keeps the pipe and stopped reading;
  `edom 2>&1 | less` left at a prompt) fills, and a blocking write then waits forever: the
  shell MUST write messages from a thread of its own through a queue of at most 1,000 lines
  (the oldest dropped first, counted), or with standard error made non-blocking and
  `EAGAIN` taken as "dropped". R90's "full" is this case (D35).

Secrets typed into edom:

- **R110.** While a secret prompt has the keyboard (`spec/input/minibuffer.md`'s `secret`
  kind: `read-passwd`, a passphrase, a sudo or ssh password asked for a process) the shell
  MUST turn on macOS's secure event input (`EnableSecureEventInput`), and turn it off when
  the prompt ends, is cancelled or its window loses the keyboard, and at a quit, keeping
  the calls balanced (a count of one at most). Without it any process the owner gave Input
  Monitoring or Accessibility access to reads the secret from the event stream as it is
  typed, as Terminal's "Secure Keyboard Entry" prevents. A panic between the two calls MUST
  NOT leave it on: the guard of R36 turns it off (D36).

### Hardening, fourth pass (2026-11-22)

Signals and the processes edom starts:

- **R111.** The Lisp runtimes (the owner's and the sandbox's, with its `sandbox-exec`) MUST
  run in a process group of their own. Control-C in the terminal edom was started from
  sends `SIGINT` to the terminal's whole foreground group, and closing that terminal sends
  `SIGHUP` to it: the shell alone MUST get them, so that R107's quit runs with the runtimes
  still answering and decides what becomes of them, rather than the runtime ending at the
  same moment (Racket takes `SIGINT` as a break) and the core starting it again, init files
  and all, during the quit (D37).
- **R112.** *The quit's steps are bounded in total.* The after-loop steps of R83 for a quit
  macOS or a signal asked for (R106, R107) MUST end within 10 s of the monotonic clock
  whatever the volumes do: each wait in them MUST be bounded (the history, picks and
  minibuffer-history writers' flushes, the undo histories' writer, the save writer's
  R86 bound, the auto-saves' 5 s), and the auto-saves the quit made MUST be waited for
  before any step that is not bounded or whose bound is longer. R107 lets no second
  signal cut the steps short, so a step that never ends leaves only `SIGKILL`, and launchd
  sends that after its exit timeout (20 s by default) whether or not the auto-saves are on
  disk (D38).

Secrets typed into a terminal:

- **R113.** While the focused window shows a terminal whose pty has echo turned off with
  canonical input on (a `sudo`, `ssh`, `gpg` or `read -s` password read), the shell SHOULD
  turn on secure event input as R110 does for a secret prompt, and off when echo comes back
  or the window loses the keyboard, as Terminal's Secure Keyboard Entry does for the same
  reason. The terminal the window with the keyboard shows is the one watched
  (`Editor::terminal_watch_secret`); how its pty is looked at, and for a program in
  `edom-ptyd` how the daemon tells, is spec/platform/terminals.md R171 to R173. Every
  enable stays balanced by one disable as R110 says; a quit, a lost keyboard, another
  buffer or the terminal's end turns it off (D39).

Accessibility:

- **R114.** The frame's view SHOULD expose its contents to the macOS accessibility API (a
  text area per window with its text, point and selection, the mode line and the echo area
  as static text), so that VoiceOver and Zoom's follow-the-cursor can be used. Whatever is
  exposed, a secret prompt's text MUST NOT be: it is exposed as a secure text field with
  no value, as AppKit's `NSSecureTextField` is (D40).
- **R116.** *What is exposed.* While VoiceOver is on (`NSWorkspace.isVoiceOverEnabled`),
  after each change the engine makes, the view of the window with the keyboard MUST be an
  accessibility element of role `AXTextArea`, labelled with the name of the buffer the
  selected window shows, whose value is that buffer's text around point (R117), whose
  selected text range is the active region, or point with length 0, in UTF-16 code units
  of that value, and whose insertion point line is point's line within it (from 0); its
  two children (`NSAccessibilityElement`) are the mode line (`AXStaticText`, the
  segments' texts joined by two spaces) and the echo area (`AXStaticText`: the message, or
  an open prompt's question and input). Only what changed since the last time is set
  again (`Editor::accessible_view`, `edom_webview::set_accessible`).
- **R117.** *Bounded.* The value MUST be at most the 100 lines on either side of point's
  (`ACCESSIBLE_LINES`) and at most 65,536 characters (`ACCESSIBLE_CHARS`), cut around point
  when one line is longer, so that a large buffer costs no more at each key.
- **R118.** *A secret prompt.* While a secret prompt is open the echo area MUST be of role
  `AXTextField`, subrole `AXSecureTextField`, labelled with the question and with no value;
  the prompt's input appears nowhere in what is exposed (spec/input/minibuffer.md#R97).
- **R119.** *What VoiceOver is told.* A changed value posts `AXValueChanged`, a changed
  selection or insertion line `AXSelectedTextChanged`, another buffer
  `AXFocusedUIElementChanged` and an announcement of its name; a new message is announced
  (`AXAnnouncementRequested`), and a prompt when it opens, not at each key typed into it.

### Seventh pass (2026-11-24): failures said where nobody reads

A Finder-started app's standard error goes nowhere (`shell/src/panics.rs:5-6` says so of
panics). No earlier pass asked which failures are said only there.

- **R115.** *A failure that loses or stops keeping the owner's state MUST reach him in
  edom, not only on standard error.* Each of these MUST be put where the owner looks (the
  echo area and `*Messages*` when it happens while a frame is up; otherwise the next
  start's startup notes, as R20's are), besides standard error: the session not written
  (R16, R19's `.unsaved-` file and where it is, the writer stopped, the session not taken);
  an undo history, the picks or a history not written; a run without the one-edom lock
  (R24), since two runs then write the same session, trust and grants files over each
  other (R93); panics not logged (R33); quit signals or the system's quit not turned into
  edom's quit (R106, R107), since unsaved buffers are then ended without the question. A
  message MAY be said once per kind per run. Messages that only describe a measured run
  or a test's script are exempt (D43).
- **R120.** *The shell's log is a record the owner can check later.* Every line the shell
  says (`say!`, and each R115 failure) MUST also be appended to the panic log (R33, with
  R34's bound and R70's modes, the `.1` it turns over to included), prefixed with its time
  in UTC (`2026-11-24T09:05:03Z`) and with every address (`scheme://...`) replaced by
  `<url>`, through the writer thread of R35, never on the editor's thread: an app started
  from the Dock has no standard error. Each time a profile's site data is put in place at
  a start (restored, sealed again from a live folder the last run left, or started
  empty) and each time a quit seals, puts a backup back or removes it, a record MUST be
  written: the time, files, bytes, the archive's size, how many origins (WebKit's origin
  directories) the copy holds, how long the seal waited for WebKit, whether the copy was
  steady, whether the live folder was removed or kept, and whether the archive it replaced
  was kept as a backup; a quit's seal also says how the origins changed since this run's
  restore (`origins 46 → 45: 1 gone, 0 new`). A quit's record MUST be appended to the log
  by the thread that sealed, before the quit goes on, and kept beside the archive
  (`site-data.last-seal`, 0600) for the next start, whose restore record ends with it; the
  start's record MUST be shown in `*Messages*` once. No record MAY name an origin, a site
  or an address: browsing data stays out of the log.

### Eighth pass (2026-11-24)

- **R121.** *What is exposed goes with VoiceOver and the keyboard.* A view MUST expose
  buffer text (R116) only while VoiceOver is on and its window has the keyboard: when
  VoiceOver goes off, or the window loses the keyboard, the value, the selected range and
  the echo area's value it exposed MUST be cleared, so that no buffer text (a buffer since
  killed, a decrypted file's) stays readable by every application the owner gave
  Accessibility access to. The echo area's value is bounded as R117 bounds the text area's
  (`ACCESSIBLE_CHARS`), a prompt's input included.
- **R122.** *Text the system types is input.* Text the system commits or inserts
  (spec/input/keymaps.md#R107, #R110) MUST be held to what R72 and R82 hold keys to: in
  degraded mode and once a quit is requested none of it reaches the editor.
- **R123.** *Traces stay out of the log.* What the shell says only because a trace or a
  measurement asked for it (`EDOM_WEB_TRACE`'s page messages, web events and shares,
  `--frame-log`'s line a frame, `EDOM_TRACE_STALLS`, a script's steps) MUST NOT be
  appended to the log of R120: it carries a page's messages and fields, and at a line a
  frame it turns the log over (R34) within minutes, taking the panic records R33 keeps
  with it. An address is replaced (R120) wherever it starts in a word, after `=`, `:`,
  `(`, a quote or any blank, not only after a space.

### Twelfth pass (2026-11-28): what a panic record carries

- **R124.** *A panic record is not a copy of the owner's text.* A panic's message is
  written whole into its record today (R33), up to 64 KiB, and Rust's own messages quote
  what they were given: a string sliced off a character boundary is quoted (`byte index N
  is not a char boundary; it is inside 'x' of `...``, up to 256 bytes), and an `unwrap`,
  `expect` or `assert_eq!` prints the `Debug` form of its values, which may be a buffer's
  line, a secret prompt's input or a file's bytes. The record MUST keep at most the first
  line of the message and at most 200 characters of it, the site and the place (R33), and
  the backtrace (addresses and symbol names only); and the message R37 shows MUST say that
  the log can hold text from the owner's buffers and is his to read before he shares it.
  (Bug class: a panic in text handling while a decrypted file or a password prompt is
  open, its log attached to a public issue as the message invites.)

### Thirteenth pass (2026-11-30): windows go before the process does

- **R125.** *A quit closes its windows.* The `exiting` handler MUST hide and close every
  window while AppKit's loop still runs, before the after-loop steps (R83) and the exit;
  a quit macOS asks for (R106: the menu's Quit, the Dock, a log out), where AppKit ends the
  process without `exiting` running, MUST close them before its after-loop steps too. A
  window manager learns a window went from its close; one still open when the process
  exits is missed. (Bug class: after `restart-edom` or a quit, AeroSpace kept the quit
  edom's windows as tiles, so the next edom shared its workspaces with dead windows and
  showed at half the screen.)

## 5. State and persistence

- **Start marker** `starting` (beside the session file), written atomically, mode 0600:
  `marker = phase " " count "\n"`, `phase = "init" | "restore" | "drawing"`, `count` a
  decimal u32 (missing or unparsable: 1). Unreadable: R28.
- **Lock file** `instance.lock` (mode 0600): empty, or one line, the absolute path of the
  holder's editor-server socket, then `\n`. Only the holder writes it. A stale path is
  harmless: whoever takes the lock empties it.
- **Session file** (format: the core's): written by a writer thread through `write_atomic`
  (R79: a temporary `.NAME.edom-PID-N.tmp` beside it, created exclusively, mode 0600,
  `fsync`, rename); only the newest
  session of those queued is written. Saved when changed and no input has arrived for 1 s,
  and at quit whatever changed. Backups `NAME.bak.1` to `.bak.3` as FILES-0017 says. A file
  from a newer version MUST never be written over. A file that cannot be read or understood
  is moved aside by the load (`NAME.broken-TIME`). Unsaved sessions: R39.
- **Panic log**: R33, R34, R70, R71. Plain text, records appended; owner-only (R70), since
  a panic's message can quote buffer text.
- **Editor-server directory**: a fresh `$TMPDIR/edom-PID-HEX` (mode 0700, created
  exclusively, up to 16 attempts) removed at exit; or, when terminals live in the daemon,
  the fixed `$TMPDIR/edom-edit` if it is private and no other edom answers there, kept.

## 6. Errors

All on stderr, prefixed `edom-shell: `, unless said otherwise.

| When | Message |
|---|---|
| Bad argument | `MESSAGE` and the usage text; exit 2 (R1) |
| Script unreadable | `PATH: ERROR`; exit 2 |
| No GPU | the renderer's error; exit 1 |
| No Lisp root | `cannot find the repository root (no lisp/runtime above the executable; set EDOM_ROOT); running without Lisp`, and the echo area (R17) |
| Lisp failed | `running without Lisp: ERROR`, and the echo area (R17) |
| Lock | R24's three messages |
| Window | `cannot open a window: ERROR` (first window: the run fails, exit 1); `frame N: ERROR` for another |
| Frame | `cannot draw a frame: ERROR`; a measured run exits 1, a plain run goes on (R76) |
| Cookies at quit | `the cookies of PROFILES did not come in time; their jars keep the last save` (R82) |
| Session writer | `the session writer has stopped` (R81: a new one is started) |
| Bench | `bench stalled: no frame was presented within 5s (after M of N keys); is the window visible?`; `bench ended early: M of N keys measured` |
| Script | `the script failed: FAILURE`; exit 1 |
| Restart | `restart: cannot tell which edom is running`, `restart: ERROR` |
| Panic caught | the echo area of R37; degraded mode: `N internal errors in a short time; degraded mode` |
| Saving paused at quit | `saving was paused (WHY); this run's session is in PATH` |
| Session write | `cannot save the session to PATH: ERROR` |
| Private directory | `cannot make DIR private: ERROR` |

## 7. Security

- The shell acts as the owner. Untrusted input reaching it: the command line (any program of
  the owner can start the signed binary with any arguments), Apple events from other
  applications, the lock file's contents, and the editor-server socket's peers.
- Arguments that hand the run to something else (`--script`, `--bench-keys`,
  `--exit-after-ms`, `--web-inspectable`, `--web-extension-apps`, `--dev-lisp`,
  `--init-home`, `--init-cache`) MUST NOT get the Keychain's key (R11, R12, R95, SEC-0067,
  SEC-0073, SEC-0078); a test key never touches the owner's web directory (R94), and a run
  without the lock never touches the owner's files (R93).
- The Lisp root is never the working directory (R18, F-27); inside a bundle the bundle's own
  read-only, signed Lisp is run (SEC-0058, SEC-0073). `tools-path` is inside the signed
  bundle.
- State files and directories are owner-only (R14, R23, §5). The editor-server directory is
  created exclusively, mode 0700, in the per-user `$TMPDIR` (audit A-22, R86); its name is not secret.
- The lock file's socket path is only connected to, as the owner; the running edom accepts
  only absolute paths and http(s) URLs over it (decision 0036). Apple-event URLs other than
  http(s) are refused by the editor (`delivered_links_open_as_pages_and_others_are_refused`).
- A visible window sets the editor's question delay (`QUESTION_DELAY`, 500 ms) so that keys
  typed before a question appears do not answer it (SEC-0086); remote control may ask only in
  a visible window (decision 0070).
- `edom_webview::ignore_unknown_arguments` keeps AppKit from treating edom's flags as
  documents.

By attacker (`docs/threat-model.md`):

- **Another local user** cannot plant a file or link where the shell writes: state lives
  under the owner's 0700 directories (R14), the per-user `$TMPDIR` (R86), never `/tmp`
  (R70); the second launch talks only to a socket whose token only the owner can read
  (R84, R85); the lock file is 0600 (R23).
- **Another application** (Apple events, `open URL`) can only ask: http(s) URLs and
  absolute paths, bounded in count and size, a burst asked about, nothing under a prompt
  (R59, R87). It cannot set the window's title (R88) or reach a command.
- **A web page and its scripts** reach the shell only through the engine and the web host:
  they cannot set an OS window's title (R88), place or size (R52 and R77 take only the
  editor's frames), nor send chords. The worst a page that makes the editor panic can do is
  degraded mode (R38, R72), in which saving still works (R75).
- **A malicious session file** (written by a crash or by hand) is bounded by R77 (window
  geometry), R80 (moved aside if unreadable) and R78 (a start it breaks leads to safe mode).
- **Another process of the same user** is out of scope; R84's lock-file bounds and R66's
  argument bounds keep such a process's mistakes from crashing edom, not from attacking it.

## 8. Performance

- Start to first frame, warm, with Lisp: about 274 to 297 ms; without Lisp 184 to 189 ms
  (docs/design/measurements.md, `just measure-startup`,
  `shell/tests/startup.rs::measure_startup`). No bound is enforced.
- Session restore of 20 files: median 1.2 ms (`measure_session_restore`).
- Idle CPU: within noise of 0 (`measure_idle_cpu`): nothing polls (R58).
- A session save does not write on the editor's thread (`session::Writer`;
  `what_a_save_costs`, ignored, timing only).
- The panic hook MUST NOT write the log on the main thread for a guarded site (R35).
- Keystroke-to-present and its target: `spec/engine/rendering.md`.
- No loop at frame rate after a failure: a caught redraw panic (R37) or a render error (R76)
  MUST NOT request another frame of that window by itself; the log write per place is
  capped (R33) and off the main thread (R35). Regression: the 2026-11-20 blank window,
  whose redraw panicked every frame and grew the log to 1.8 MB in minutes (SHELL-0002).
- The held-key repeat is at most 1,000 chords per second (R67).

## 9. Conformance

Paths are relative to the repository; `main.rs` tests are in `shell/src/run.rs::tests`.
Tests marked (window) are `#[ignore]` and run with `just test-web`.

| Rule | Test |
|---|---|
| R1, R2 | `main.rs::bad_arguments_are_rejected`, `main.rs::key_repeat_takes_delay_and_interval_or_off` |
| R3 | `main.rs::no_arguments_is_the_plain_window` |
| R4 | `main.rs::bench_script_defaults`, `main.rs::bench_flags` |
| R5 | `main.rs::evil_is_on_unless_asked_otherwise_or_benching` |
| R6 | `main.rs::only_a_plain_run_has_a_session` |
| R7 | `main.rs::a_plain_run_keeps_its_trust_and_a_scripted_one_only_with_a_file`, `..._keeps_packages_...`, `..._keeps_its_history_...`, `..._has_the_blocker_...`, `..._has_the_daemon_...` (downloads unchecked) |
| R8 | unchecked |
| R9 | `main.rs::only_a_plain_run_caches_the_compiled_init` (init home and record unchecked) |
| R10 | `main.rs::only_a_plain_run_takes_the_instance_lock`, `shell/tests/instance.rs::a_scripted_run_leaves_the_lock_alone` (window) |
| R11 | `main.rs::only_the_owners_plain_run_opens_the_jars_with_the_keychains_key`, `main.rs::site_data_is_kept_by_the_plain_run_and_by_a_script_that_asks` |
| R12, R13, R14 | unchecked |
| R15 | unchecked (order); `shell/tests/startup.rs::measure_startup` prints the phases |
| R16 | unchecked |
| R17 | `shell/src/startup.rs::tests::safe_mode_is_said_last_even_without_lisp` (the message); the fallback itself unchecked |
| R18 | `engine/src/root.rs::tests::finds_the_repository_from_inside_it`, `gives_up_outside_a_repository`, `a_bundle_runs_its_own_lisp` |
| R19, R20 | unchecked |
| R21 | `shell/tests/instance.rs::a_second_shell_hands_its_file_to_the_first_and_exits` (window, forwarded files only); otherwise unchecked |
| R22 | unchecked |
| R23 | `shell/src/instance.rs::tests::the_first_claim_holds_the_lock_privately_and_the_next_waits_for_the_socket` |
| R24 | `shell/tests/instance.rs::a_second_shell_hands_its_file_to_the_first_and_exits` (window); the timeout and `Unlocked` unchecked |
| R25 | `shell/src/instance.rs::tests::arguments_are_files_made_absolute_or_urls`, `core/tests/edit_server.rs::another_launch_can_ask_for_a_frame` |
| R26 | `shell/tests/instance.rs::a_second_shell_hands_its_file_to_the_first_and_exits` (socket written), `core/tests/edit_server.rs::another_launch_forwards_its_files_and_asks_to_come_forward` (raise request); the window raise unchecked |
| R27, R28 | `shell/src/startup.rs::tests::a_start_that_finishes_leaves_no_marker`, `starts_that_do_not_finish_are_counted_and_say_where_they_stopped` (R28's unparsable case unchecked; removal at first frame unchecked) |
| R29, R30, R32 | `shell/src/startup.rs::tests::safe_mode_comes_from_the_last_start_the_flag_or_option` (Option detection unchecked); R32 also `::safe_mode_is_said_last_even_without_lisp` |
| R31 | `shell/src/session.rs::tests::safe_mode_leaves_the_session_file_until_it_is_restored`; mode line `core/tests/data_safety.rs::saving_is_paused_until_the_owner_says_to_go_on` |
| R33 | `shell/src/panics.rs::tests::a_place_is_logged_a_hundred_times_then_one_in_a_hundred` (record format unchecked) |
| R34 | `shell/src/panics.rs::tests::the_log_is_turned_over_at_its_limit` |
| R35 | unchecked |
| R36 | `shell/src/panics.rs::tests::a_caught_panic_is_an_error_and_the_site_is_left` (that each handler is guarded: unchecked) |
| R37 | unchecked (shell side); `core/tests/data_safety.rs::saving_is_paused_until_the_owner_says_to_go_on` |
| R38 | `shell/src/panics.rs::tests::five_panics_in_ten_seconds_degrade_once`, `panics_spread_out_do_not_degrade`, `shell/src/app.rs::tests::the_notice_says_what_each_key_does` (the keys and drawing unchecked) |
| R39 | `shell/src/session.rs::tests::after_a_caught_panic_the_session_is_not_saved_over`, `core/tests/data_safety.rs::undo_histories_are_not_written_while_saving_is_paused` |
| R40, R42 | `shell/src/keys.rs::tests::translation_table`, `chords_round_trip_through_the_key_syntax`, `appkit_keys_and_chords_agree` |
| R41 | `shell/src/keys.rs::tests::typing_and_default_bindings_reach_the_core` |
| R43 | `shell/src/keys.rs::tests::command_chords_reach_the_workspace_commands` (the translation; the absent menu unchecked) |
| R44 | `shell/src/held.rs::tests::a_held_key_repeats_after_the_delay_then_every_interval_and_stops_when_released`, `a_shifted_key_is_released_by_its_place_on_the_keyboard`, `a_late_wake_up_sends_one_repeat_not_a_burst`, `the_repeat_stops_when_the_editor_no_longer_wants_it` (focus loss unchecked) |
| R45 | unchecked (environmental) |
| R46 | `core/tests/files.rs::quitting_asks_when_a_file_buffer_is_unsaved`, `core/tests/data_safety.rs::the_quit_says_when_text_without_a_file_is_too_large_to_keep`, `core/tests/auto_revert.rs::a_quit_waits_for_the_saves_being_written`, the distribution's s_q_does_nothing_and_c_x_c_c_quits (example config) |
| R47 | `core/tests/files.rs::restarting_asks_as_quitting_does_and_asks_for_a_restart` |
| R48 | `core/tests/data_safety.rs::save_buffers_restart_edom_saves_every_buffer_and_restarts` |
| R126 | unchecked by a test (the swap runs in `/bin/sh` after the process exits; tried by hand on a copy, 2026-12-16) |
| R49 | `shell/tests/web.rs::frames_open_draw_take_a_page_with_them_and_close` (window; frame closing); `core/tests/frames.rs::closing_the_last_frame_quits`; `shell/src/app.rs::tests::the_last_frames_close_button_asks_about_unsaved_changes` (what the last frame's close button runs; the window event itself unchecked) |
| R50 | `shell/src/session.rs::tests::the_session_is_saved_when_idle_and_on_quit_and_restored_at_the_next_start` (the save at finish); the order unchecked |
| R51 | unchecked |
| R52 | `shell/tests/web.rs::frames_open_draw_take_a_page_with_them_and_close` (window) |
| R53 | `shell/src/app.rs::tests::the_title_bar_inset_is_the_title_bar_at_the_displays_scale` (attributes, drag unchecked) |
| R54, R55 | unchecked |
| R56 | `shell/src/appearance.rs::tests::the_window_is_given_an_appearance_only_when_the_choice_changes` (scale unchecked) |
| R57 | `shell/tests/web.rs::the_invisibility_watch_sees_windows_on_the_screen` (the watch); every windowed test runs invisible under it |
| R58 | `shell/tests/startup.rs::measure_idle_cpu` (measurement, no assertion of a bound) |
| R59 | `shell/src/system_open.rs::tests::delivered_links_open_as_pages_and_others_are_refused`, `shell/tests/system_open.rs::apple_events_from_other_applications_are_refused_or_opened` (ignored, by hand) |
| R60 | unchecked |
| R61, R62 | `scripts/check-app.sh` (run by `make-app.sh`; not a cargo test): signature, hardened runtime, no entitlement, no nix-store library, the three tools, no usage descriptions, URL and document types, read-only compiled Lisp. Licence files, icon, `tools-path` and the identifier refusal unchecked |
| R63 | unchecked |
| R64 | `main.rs::json_strings_are_escaped`, `shell/src/stats.rs::tests::*` (summary fields and percentiles); stall unchecked |
| R65 | `shell/src/startup.rs::tests::safe_mode_is_said_last_even_without_lisp` |
| R66 | `main.rs::bad_arguments_are_rejected` (the bounds), `shell/src/held.rs::tests::a_zero_or_huge_repeat_neither_floods_nor_panics` (the held key's instants); the loop's other instants unchecked |
| R67 | `shell/src/held.rs::tests::a_zero_or_huge_repeat_neither_floods_nor_panics` |
| R68 | `shell/src/app.rs::tests::a_stall_trace_that_is_not_a_finite_number_in_range_is_ignored` |
| R69 | `shell/src/panics.rs::tests::the_log_is_under_an_absolute_home_or_a_private_tmpdir_and_never_relative` (the log); the other paths go through `edom_shell::home_dir`, unchecked by a test |
| R70 | `shell/src/panics.rs::tests::the_log_is_under_an_absolute_home_or_a_private_tmpdir_and_never_relative`, `the_log_is_private_and_never_written_through_a_link` |
| R71 | `shell/src/panics.rs::tests::a_record_and_the_places_counted_are_bounded` |
| R72, R73, R74, R75 | unchecked (need a window) |
| R76 | `shell/src/panics.rs::tests::a_frame_error_is_said_once_a_minute` (the message's rate); the rest needs a window |
| R77 | `shell/src/app.rs::tests::a_restored_frame_is_brought_onto_a_screen` |
| R78 | `shell/src/startup.rs::tests::starts_that_do_not_finish_are_counted_and_say_where_they_stopped` (a start that ends early leaves its marker), `a_marker_longer_than_four_kib_is_unparsable_and_the_count_saturates` |
| R79 | `shell/src/session.rs::tests::the_session_file_is_the_owner_s_alone`, `the_session_is_written_through_no_link_put_beside_it` (the session; the marker unchecked) |
| R80 | `shell/src/session.rs::tests::a_session_from_a_newer_version_is_never_written_over`, `an_unreadable_session_is_moved_aside_and_not_saved_over`, `the_file_saved_over_is_backed_up`, `saves_that_pile_up_are_written_once_and_the_last_one_wins` |
| R81 | `shell/src/session.rs::tests::a_writer_that_stopped_is_replaced_and_the_session_still_saved` |
| R82 | `shell/src/app.rs::tests::only_input_is_kept_from_the_editor_after_a_quit` (which events are input); the loop unchecked |
| R83 | unchecked |
| R84 | `shell/src/instance.rs::tests::only_an_absolute_first_line_of_the_lock_file_is_a_socket` (the lock file); the token file's checks (the function `read_edit_server_token` in `core/src/edit_server.rs`) are unchecked by a test of a bad token file |
| R85 | `core/tests/edit_server.rs::a_request_without_the_token_is_refused`, `a_long_request_and_one_client_too_many_are_refused`; the second launch's retry after a refusal unchecked |
| R86 | `shell/src/run.rs` none; `check_private` unchecked by a test here |
| R87 | `webview/src/open.rs::tests::requests_wait_until_taken_and_wake_the_front_end` (queue bound), `core/tests/system_open.rs::other_schemes_are_refused_and_said`, `a_burst_is_asked_about_once_and_no_opens_none`, `the_burst_counts_only_the_recent_window`, `nothing_opens_under_a_prompt_and_what_came_opens_after_it`; the `odoc` item bound, the URL size and `WAITING_LIMIT` unchecked |
| R88 | unchecked |
| R89 | unchecked (a statement of the states; its parts are R29 to R39, R72 to R76 and `spec/core/session.md` R21 to R24, checked there) |
| R90 | `shell/src/lib.rs::tests::a_message_to_a_broken_standard_error_is_dropped` (the `say!` every message goes through) |
| R91 | unchecked (needs a panic escaping winit's loop; `run` catches it, runs `after_loop`, then resumes it) |
| R92 | unchecked (needs a panic in a step of `resume`, in a window) |
| R93 | `shell/src/run.rs::tests::a_run_without_the_lock_shares_none_of_the_owners_files` |
| R94, R95 | `shell/src/run.rs::tests::a_test_key_needs_its_own_directory_and_chosen_init_files_hand_the_run_over` |
| R96 | `shell/src/run.rs::tests::a_switch_given_a_value_and_an_empty_path_are_refused` |
| R97 | `shell/src/instance.rs::tests::without_a_working_directory_relative_files_are_refused_not_put_at_the_root` |
| R98 | `core/tests/key_repeat.rs::a_delay_or_interval_past_ten_seconds_is_refused` (the setting; `--key-repeat` by `shell/src/run.rs::tests::bad_arguments_are_rejected`) |
| R99 | `core/tests/auto_revert.rs::saving_every_buffer_without_questions_does_not_write_over_a_changed_file` |
| R100 | `shell/src/session.rs::tests::safe_mode_looks_at_the_session_file_before_it_may_save_over_it` |
| R101 | `shell/src/app.rs::tests::with_no_display_a_saved_size_is_not_used` |
| R102 | `shell/src/instance.rs::tests::a_holder_that_never_answers_keeps_an_attempt_only_the_time_left` |
| R103 | `shell/src/instance.rs::tests::the_lock_is_never_taken_through_a_link_and_is_closed_to_others` |
| R104 | `shell/src/startup.rs::tests::a_run_that_ends_just_after_its_first_frame_leads_to_safe_mode` (the marker's phase; the 30 s and the quit in a window unchecked) |
| R105 | unchecked (second pass, 2026-11-21) |
| R106 | `core/tests/data_safety.rs::a_quit_from_outside_auto_saves_before_it_asks_or_goes` (the auto-save and the question; AppKit's `NSTerminateLater` and its reply unchecked: only a windowed run with a log out could) |
| R107 | `terminal/src/sys.rs::signal_tests::a_quit_signal_wakes_the_listener_and_does_not_end_the_process`, `core/tests/data_safety.rs::a_quit_from_outside_auto_saves_before_it_asks_or_goes` |
| R108 | `protocol/src/log.rs::tests::a_stalled_standard_error_never_holds_up_who_says_a_message`, `lisp-host/src/child.rs::tests::the_runtimes_output_is_read_to_its_end_in_lines_of_bounded_length` |
| R109 | `protocol/src/log.rs::tests::a_stalled_standard_error_never_holds_up_who_says_a_message` |
| R110 | `shell/src/app.rs::tests::secure_input_is_wanted_only_while_a_secret_prompt_has_the_keyboard` (when it is wanted; the system call unchecked) |
| R111 | `lisp-host/tests/spawn.rs::the_runtime_runs_in_a_process_group_of_its_own` |
| R112 | `core/tests/data_safety.rs::a_writers_flush_at_quit_ends_at_its_bound` (one writer's bound; the session writer's, the save writer's within the total, and the total are unchecked: D41) |
| R113 | `shell/src/app.rs::tests::secure_input_is_wanted_while_the_focused_terminal_reads_a_password`, `core/tests/terminal.rs::a_password_read_in_the_watched_terminal_is_reported` (when it is wanted; the system call unchecked) |
| R114 | `core/tests/accessibility.rs::the_text_point_selection_and_echo_area_are_exposed`, `core/tests/accessibility.rs::a_secret_prompt_exposes_its_question_and_never_its_input` (what is exposed; AppKit's side unchecked: D40) |
| R116 | `core/tests/accessibility.rs::the_text_point_selection_and_echo_area_are_exposed` (the editor's side) |
| R117 | `core/tests/accessibility.rs::only_the_lines_around_point_are_exposed` |
| R118 | `core/tests/accessibility.rs::a_secret_prompt_exposes_its_question_and_never_its_input` (the editor's side) |
| R119 | Untested (only a run with VoiceOver on could see the notifications: D40). |
| R120 | `shell/src/lib.rs::tests::what_the_shell_says_is_in_its_log_without_addresses`, `shell/src/panics.rs::tests::the_log_has_times_no_addresses_and_a_private_old_file`, `shell/src/cookies.rs::tests::site_data_records_say_counts_and_never_a_sites_name`, `webview/src/sitedata.rs::tests::seals_and_restores_count_origins_and_leave_a_note_without_names`, `protocol/src/log.rs::tests::a_lost_state_failure_reaches_the_kept_record` (the windowed quit writing its record unchecked) |
| R121 | Untested (not built: D45). |
| R122 | `shell/src/app.rs::tests::system_text_does_not_reach_a_degraded_editor` (the gate; winit's IME left on when degraded mode begins is unchecked) |
| R123 | `shell/src/panics.rs::tests::the_log_has_times_no_addresses_and_a_private_old_file` (the address filter), `shell/src/lib.rs::tests::traces_never_reach_the_log` |
| R115 | `core/tests/lost_state.rs::a_file_of_the_owners_state_not_written_is_shown_once_in_the_echo_area_and_messages`, `protocol/src/log.rs::tests::a_lost_state_failure_waits_to_be_shown_once_per_kind`, `shell/src/panics.rs::tests::no_panic_log_is_shown_in_edom`, `core/tests/trust.rs::a_run_writing_the_trust_file_keeps_what_another_run_changed_in_it`, `core/tests/grants.rs::a_run_writing_the_grants_file_keeps_what_another_run_changed_in_it` (the shell's tick showing them, and the failures at a quit, unchecked: D43) |

Twelfth pass, built with SEC-0176:

| Rule | Test |
|---|---|
| R124 | `shell/src/lib.rs::tests::a_panic_record_holds_no_text_the_panic_quoted` (the hook the app installs, the log under a temporary HOME; seen failing first: the record held an `assert_eq!`'s "my password is swordfish" and an `unwrap`'s "token=abcdef"; this toolchain's slicing message quotes no text), `shell/src/panics.rs::tests::a_record_keeps_a_short_first_line_with_quoted_text_hidden`; R37's new words unchecked |

Rules no test checks: R8, R12, R13, R14, R15, R16, R19, R20, R22, R35, R45, R51, R54,
R55, R60, R63, R72, R73, R74, R75, R83, R86, R88, R89, R91, R92, R105, R111, R112, R119,
R121, R122, R123; partly unchecked: R7, R9, R17, R21, R104, R106, R110, R113, R114, R116, R118,
R24, R26, R27, R28, R29, R36, R37, R38, R43, R44, R49, R50, R53, R56, R61, R62, R64, R66,
R69, R76, R79, R82, R84, R85, R87.

### Regressions stated as rules

| Bug | Rule |
|---|---|
| A panic in a key handler aborted edom with every unsaved buffer (SHELL-0001) | R36 |
| A restored 3.5 MB one-line session panicked every frame; each caught panic asked for a redraw, a backtrace was written on the main thread each time, the log reached 1.8 MB (SHELL-0002) | R33, R35, R37, R76, §8 |
| A caught panic's half-changed editor was saved over the session at the next idle save (SHELL-0002) | R39 |
| Every start restored the session that broke drawing, and the Finder gives no `--no-session` (SHELL-0003) | R27 to R31, R78 |
| The last frame's close button quit without the unsaved question (SHELL-0004, 8f42de27) | R49 |
| A safe start without Lisp showed the Lisp message, not safe mode's (SHELL-0004) | R65 |
| The session and start marker were written by the shell's own writer, which followed a link at its temporary name (c5418fcd, SEC-0065) | R79 |
| Keys a window manager takes (`alt-c`, `alt-q` under aerospace) looked like edom bugs | R45 |

### Tests to tag

None: every test the table cites carries its `spec:` comment.

## 10. Divergences

- **D1 (R76).** Resolved: a render error in a plain run is said once a minute per message,
  logged, and counted at site `redraw` (`App::frame_failed`); only a measured run ends with
  it. Device loss is recovered by the renderer (`spec/engine/rendering.md` R71). Left as
  the rule allows: `shell/src/app.rs` `resume` still ends the run when the first window
  cannot be opened, which is before the session is restored.
- **D9 (R77).** The shell brings every saved rect onto a display (`onto_screen`, also for
  the first window now), using the displays' whole areas from winit, which does not give
  the visible area (without the menu bar and the Dock).
- **D13 (R83).** R50 omitted `savehist_flush` (`shell/src/app.rs`); R83 states the order as
  built. `exiting` now runs in site `exit`.
- **D15 (§5).** The session's temporary name was given as `NAME.tmp-PID`; the core's writer
  names it `.NAME.edom-PID-N.tmp` (`core/src/fs.rs:478`). §5 now says so (R79).
- **D16 (§7).** §7 said the editor-server directory has an "unpredictable" name; it is the
  pid and the clock's nanoseconds (`shell/src/run.rs:650-658`). Exclusive creation is what
  protects it (R86); the text is corrected there.

### Second pass (2026-11-21)

The first round's D2 to D14 were checked against the code and are fixed as their rules
say: held keys in degraded mode (`shell/src/app.rs:1225-1228`, `:1366-1370`,
`:1964-1972`), the notice's draw error (`:1420-1429`), the panic log (`shell/src/panics.rs:63-73`,
`:241-310`), `HOME` (`shell/src/lib.rs:62-65`), the flags' bounds and `checked_add`
(`shell/src/run.rs:121-143`, `:207-215`; `shell/src/held.rs:57`, `:108-113`;
`shell/src/app.rs:1207-1211`), `EDOM_TRACE_STALLS` (`shell/src/app.rs:34-37`), records and
places (`shell/src/panics.rs:150-180`), the marker's read (`shell/src/startup.rs`, 4 KiB,
non-blocking), the session writer (`shell/src/session.rs`, `catch_unwind` in the writer
and a new writer on a failed send), input after a quit (`shell/src/app.rs:1745-1750`,
`:1710`, `:1722`), `exiting` in site `exit` (`:1316-1320`) and the lock file's read
(`shell/src/instance.rs:103-125`). None is reopened. R72 to R75, R83 and R86 are still
checked by no test. New:

- **D17 (R90, R91).** Resolved (third round, 2026-11-22): every message of the shell
  (`shell/src`, not the `edom-ctl` and `edom-edit` command-line tools) goes through
  `say!` (`shell/src/lib.rs`), which drops a line standard error refuses, the panic
  hook's included; `run` catches a panic or an error out of `run_app`, runs the after-loop
  steps (`after_loop`), then resumes the panic or returns the error. As found: `eprintln!` is used for every message (13 in `shell/src/app.rs`, 31
  in `shell/src/run.rs`, 8 in `shell/src/session.rs`, 9 each in `cookies.rs` and `web.rs`)
  and panics when stderr is a broken pipe or a closed terminal. Inside a site that is a
  caught panic per message, so a frame error (`app.rs:543`) or a failed open counts toward
  degraded mode. Outside one it escapes: `App::caught` prints at `shell/src/app.rs:1365`,
  `:1371-1374` and `notice_cannot_be_drawn` at `:1389`, after `guarded`'s catch has
  returned. A panic that escapes a handler unwinds out of winit's `run_app`, and
  `shell/src/app.rs:371` (`event_loop.run_app(&mut app)?`) then never reaches the
  after-loop steps at `:376-390`: the session, the history, the picks, the saves being
  written and the undo histories are all lost (SHELL-0001's failure, by another path).
  An `Err` from `run_app` skips them the same way.
- **D18 (R92).** Resolved (third round, 2026-11-22): `resume` runs the clipboard, the web host, the files (each of grants, trust, packages and the init digest on its own), the restore, the first frame's place and the appearance each in a guarded site, the command line's files one by one, and makes open requests deliverable whatever panicked. As found: `resume` (`shell/src/app.rs:1478-1625`) runs as one site, `start`
  (`:1285`); only the restore inside it is guarded on its own. A panic while the web host,
  its cookies, extensions or blocker are set up (`:1505-1570`), or while the trust or
  package files are set (`:1580-1594`), returns from `resume` before
  `restore_session` (`:1600`): the run has no `SessionSaver` (nothing saved at idle or
  quit), no trust file (`wait_for_trust_file` from `shell/src/run.rs` never ends, so
  nothing is trusted), and `open_ready` (`:1619`) stays false, so other applications'
  requests wait for the whole run. `resume` is not called again (`:1479`). A panic in
  opening a command-line file (`:758-772`, not guarded on its own) loses the same steps
  after it.
- **D19 (R93; the package store's own lock is spec/packages-system/packages#R106, D13).** Resolved (third round): `Args::default_paths` (`shell/src/run.rs`) is false for a run that takes no lock by itself, and every default path under the data directory (session, marker, grants, trust, history, packages, blocker, daemon, themes, data directory, web directory, init digest) is then its flag or none; a `--web-dir` run has no session unless `--session-file` names one. As found: The lock is skipped for `--session-file` and `--web-dir`
  (`shell/src/run.rs:610-627`) but every other default stays: with `--session-file` the
  grants (`:415-424`), trust (`:441-453`), history (`:521-534`), package directory
  (`:426-439`), blocker (`:398-413`), terminal daemon (`:367-380`), themes, data
  directory (`:498-506`) and the web directory with the Keychain's key (`:553-557`) are
  the owner's real ones; with `--web-dir` the session itself is (`:357-360`), with its
  marker. A second edom started so while the owner's runs writes the same session, jars,
  grants, trust and history as it.
- **D20 (R94).** Resolved (third round): `Args::parse` refuses `--web-test-key` without `--web-dir`. As found: `--web-test-key` in a plain run without `--web-dir` keeps the default web
  directory (`shell/src/run.rs:547-557`: `handed_over` is false, so `dir` is
  `DATA/web`) and opens it with the test key (`shell/src/cookies.rs:169-176`). The owner's
  jars do not open and are set aside as `cookies.jar.bad` (`webview/src/jar.rs:1019-1028`);
  the trust file, sealed with the cookie key, does not open and is moved aside
  (`core/src/trust.rs:372-380`); new files sealed with the test key are written, which the
  next real run in turn sets aside.
- **D21 (R95).** Resolved (third round): `lisp_chosen_by_caller` counts both flags in `keychain_secrets`, `handed_over` and `init_record`. As found: `keychain_secrets` (`shell/src/run.rs:480-485`) and `handed_over`
  (`:547-548`) do not count `--init-home` or `--init-cache`: a plain run given either runs
  caller-chosen Lisp as the owner, without the init digest record (`init_record` is none,
  `:334-345`), and with the Keychain's key and secrets.
- **D22 (R96).** Resolved (third round): a switch given an inline value, and an empty path value, are refused. As found: `Args::parse` (`shell/src/run.rs:202-213`) splits `--flag=value` and
  then matches the flag alone: `--safe=no` and `--no-session=false` turn the flag on, the
  inline value dropped. Empty path values (`--session-file=`) are taken.
- **D23 (R97).** Resolved (third round): `instance::request_for` refuses relative files without a working directory, says each, and the second launch exits 1. As found: `shell/src/run.rs:1072` makes file arguments absolute against `/` when
  the working directory cannot be read: `edom-shell notes.txt` from a removed directory
  asks the running edom to open `/notes.txt`.
- **D24 (R98).** Resolved (third round): the setting takes delay 1 to 10,000 and interval 1 to 1,000 ms (`core/src/key_repeat.rs`), as `spec/input/keymaps.md` R82 now says. As found: `--key-repeat` takes delay 1 to 10,000 and interval 1 to 1,000 ms
  (`shell/src/run.rs:130-143`); the setting takes 0 to 10,000 for both
  (`core/src/key_repeat.rs:78-80`), raising an interval of 0 to the minimum.
- **D25 (R99).** Resolved (third round): `save_all_file_buffers` leaves a file changed on disk and reports `NAME: changed on disk since visited; not written over`. As found: `Editor::save_all_file_buffers` (`core/src/files.rs:1555-1572`, through
  `write_visited`, `:995-1003`) writes over a file that changed on disk, as its comment
  says; R48 said "without questions" and did not rule it out. A restart after an internal
  error is when the owner is least likely to see that a file was replaced.
- **D26 (R100).** Resolved (third round): `options_without_loading` looks at the file with `Editor::check_session_file`, also after a restore that panicked. As found: `options_without_loading` (`shell/src/session.rs:78-84`) gives
  `save: true` without looking at the file; after `resume-automatic-saving` in safe mode
  (or after a restore that panicked, `shell/src/app.rs:740-746`), the next save writes over
  a session from a newer version or one that cannot be understood (a `.bak.1` is kept,
  but R80 says never).
- **D27 (R101).** Resolved (third round): with no display the window opens at 900 by 600 at its saved position. As found: `onto_screen` (`shell/src/app.rs:2234-2236`) returns the rect only
  raised to the minimum when there is no display: a planted `width 4294967295` opens a
  window of that size, whose every frame is `TooLarge` (R76).
- **D28 (R102).** Resolved (third round): each attempt waits only the time left (`forward_to_running_within`), and the token file is read for at most 129 bytes. As found: Each attempt of a second launch sets a fresh `FORWARD_TIMEOUT` read
  and write deadline (`core/src/edit_server.rs:187-188`) and the loop looks at the clock
  only after it (`shell/src/instance.rs:146-156`): a holder that accepts and never answers
  keeps a second launch about 20 s. `read_edit_server_token` reads the whole file before
  the 128-byte check (`core/src/edit_server.rs:85-87`).
- **D29 (R103).** Resolved (third round): `open_lock` opens with `O_NOFOLLOW`, takes only a regular file of the user's and makes it 0600. As found: `open_lock` (`shell/src/instance.rs:72-90`) follows a link at the lock's
  name and does not look at what it opened; `try_take` then empties it (`:95`). With the
  default path this is inside the 0700 data directory; with `--instance-lock` or
  `$EDOM_INSTANCE_LOCK` in a shared directory another user's link empties a file of the
  owner's.
- **D30 (R104).** Resolved (third round): the marker says `running` at the first frame and goes 30 s later or at a quit (`first_frame_drawn`, `tick`); a quit before then removes it, a panic that escapes does not. As found: not built: the marker is removed at the first frame
  (`shell/src/app.rs:1131-1146`), so a session that crashes edom a moment after it is
  drawn crashes every start (safe mode needs Option held or `--safe`, which the Finder
  does not give).
- **D31 (R27 and `spec/core/session.md` R23).** Resolved (third round): both now say the marker is rewritten `running` at the first frame, presented or built for an occluded window, and goes as R104 says. As found: The two disagree on when the marker goes:
  core/session R23 says "once the first frame is on the screen", R27 (and the code,
  `shell/src/app.rs:1131-1135`) also when it is built for an occluded window. R27 is what
  is built; core/session R23 should cite it.

### Third pass (2026-11-22)

- **D32 (R106).** Resolved (fourth round): the shell adds `applicationShouldTerminate:` to winit's delegate (`edom_webview::on_system_quit`); it answers `NSTerminateLater`, and the loop auto-saves every modified buffer and asks as `save-buffers-kill-terminal` does (`Editor::begin_system_quit`); a no or a cancel replies NO, a yes runs the after-loop steps (once, `after_loop`) and then replies YES from the run loop (SHELL-0005). As found: A quit macOS asks for loses what the after-loop steps would keep.
  The shell installs no `applicationShouldTerminate:`; winit 0.30.13's
  `applicationWillTerminate:` (`winit-0.30.13/src/platform_impl/macos/app_state.rs:166-171`)
  sends only `LoopExiting`, which the shell's `exiting` (`shell/src/app.rs:1369-1373`) uses
  to clear held keys, and AppKit then calls `exit`, so `run_app` never returns and `run`'s
  after-loop steps (`shell/src/app.rs:408-417`: the session, history, picks, savehist,
  saves in flight, undo histories) never run. A log out, a restart for a software update or
  the Dock's Quit therefore loses unsaved buffers' text since the last auto-save without a
  question, the session since the last idle save, up to 5 s of history and the undo
  histories not yet flushed. `with_default_menu(false)` (`shell/src/app.rs:2162`) removes
  the menu's Quit, not these. Found by reading.
- **D33 (R107).** Resolved (fourth round): `SIGTERM`, `SIGHUP` and `SIGINT` are handled (`edom_terminal::on_quit_signals`, in the glue module): the handler writes to a non-blocking socket, a thread posts `Wake::Signal`, and the loop auto-saves and quits without questions; a second signal does nothing; `SIGINT` exits 130. As found: No signal is handled: nothing in `shell/src` or `core/src` installs a
  handler (no `sigaction`, `signal_hook`), so `SIGTERM` and `SIGHUP` end edom at once with
  R50's steps skipped, as D32. `edom` started from a terminal that is then closed is killed
  so. Found by reading.
- **D34 (R108).** Resolved (fourth round): every site listed says its message through `edom_protocol::say!` (the process's log); the runtime's forwarder reads to the end in lines of at most 16 KiB whatever stderr does; the auto-save writer catches a panic of a write and counts it a failure; `runner.rs` and the bench's report write to stdout without panicking (the bench fails with status 1 when it cannot). As found: Linked crates still write with `eprintln!` while the loop runs:
  `lisp-host/src/child.rs:146` (the runtime's stdout and stderr forwarder: a broken stderr
  panics the `edom-lisp-log` thread and the runtime later blocks on a full pipe),
  `core/src/auto_save.rs:225` (the auto-save writer: a failed auto-save under a broken
  stderr panics before the failure is pushed, and the writer is gone for the run),
  `core/src/history/mod.rs:182` (the history writer), `core/src/undo_history.rs:975`,
  `core/src/web.rs:1587`, `core/src/picks.rs:262`, `engine/src/gpu.rs:904`,
  `engine/src/document.rs:661`, `webview/src/mac.rs:756`, `:1500`, `:3540`, `:3650`,
  `:3675` (the first two inside AppKit callbacks, where a panic does not unwind back to
  Rust's guards), `shell/src/runner.rs:69` (`println!` of a script's step), and
  `shell/src/run.rs:1487` (the bench's JSON, a panic rather than R90's exit 1). D17's
  resolution covered `shell/src` only. Found by reading.
- **D35 (R109).** Resolved (fourth round): `say!` queues the line on `edom_protocol::log` (at most 1,000 lines, the oldest dropped and counted), written by the `edom-log` thread; `main` waits at most 2 s for it at the end. As found: `say!` (`shell/src/lib.rs:13-17`) is `writeln!` to the blocking
  `std::io::stderr()`; a pipe that is full and not closed never gives an error, so the
  write waits, on the editor's thread, until the reader reads. Found by reading.
- **D36 (R110).** Resolved (fourth round): while a secret prompt has the keyboard the shell calls `EnableSecureEventInput` (`edom_webview::set_secure_input`, which keeps the count at one at most); it is turned off when the prompt ends, the window loses the keyboard, a panic is caught and at a quit. As found: Not built: nothing in the workspace calls `EnableSecureEventInput`
  (a search of `shell/`, `webview/`, `core/` finds no secure input). WebKit turns it on for
  a page's password field itself; edom's own secret prompts and terminals do not. Found by
  reading.

### Fourth pass (2026-11-22)

- **Rechecked (D32 to D36):** the fixes are there. `on_quit_signals`
  (`terminal/src/sys.rs:2800-2845`) installs a handler that only writes a byte to a
  non-blocking socket and keeps `errno`; `signal_quit` (`shell/src/app.rs:1046-1053`) ignores
  a second signal and calls `begin_system_quit(false)` (`core/src/files.rs:1778-1795`),
  which auto-saves first; `after_loop` runs once (`shell/src/app.rs:435-470`);
  `set_secure_input` keeps the count at one (`webview/src/mac.rs:3289-3302`) and
  `secure_input_wanted` (`shell/src/app.rs:2217-2223`) is checked after every engine step.
  The cited tests check the decisions; the system calls are unchecked, as the table says.
- **D37 (R111).** Resolved (round 5, 2026-11-22): both runtimes are spawned with `process_group(0)`. As found: `lisp-host/src/child.rs:213-287` spawns the runtime (and `sandbox-exec`
  for the sandbox) with no `process_group` or `setsid`, so it is in edom's group, unlike
  every program the core runs (`core/src/process.rs`, `terminal/src/sys.rs:1134-1162`).
  The runtime's main loop lets breaks through (`lisp/runtime/main.rkt:58`, `:72`): a
  Control-C in the launching terminal ends the runtime while R107's quit is starting. Found
  by reading.
- **D38 (R112).** Reopened in part (fifth pass, 2026-11-22): the session's write and the steps after `after_loop` are not bounded (D41). Resolved (round 5, 2026-11-22): `after_loop` waits for the auto-saves first, then gives the history, picks, minibuffer-history and undo-history writers at most 0.5 s each (`*_flush_within`), all steps within 10 s (`QUIT_STEPS_MAX`); the session's own write is as found. As found: `after_loop` (`shell/src/app.rs:435-470`) runs `history_flush` and
  `picks_flush`, which wait for their writer with no bound (`core/src/history/mod.rs:427-435`,
  `core/src/picks.rs:363-371`), and `undo_history_flush`, which joins its writer with no
  bound (`core/src/undo_history.rs:683-687`, `:1042-1048`), before `auto_save_finish` waits
  for the quit's auto-saves (5 s, last). Found by reading.
- **D39 (R113).** Resolved (2026-11-24, SHELL-0006, TERM-0052): `sync_secure_input` watches
  the terminal the window with the keyboard shows and turns secure input on while its
  program reads a password; a program in an `edom-ptyd` of version 3 or older (an older
  daemon still running, or a host's) is never seen to read one (spec/platform/terminals.md
  D39). As found: `secure_input_wanted` looked at the minibuffer only; a password typed
  into a terminal buffer went through the event stream unprotected.
- **D40 (R114, R116, R119).** Narrowed (2026-11-24, SHELL-0006): R116 to R119 are built
  through the view's own accessibility setters (`webview/src/mac.rs`, `set_accessible`),
  and the editor's side is tested; what remains: (1) the text area's value is set, but the
  parameterised attributes VoiceOver navigates text by (`AXStringForRange`,
  `AXLineForIndex`, `AXRangeForLine`, `AXBoundsForRange`) are not answered, which setters
  cannot give: reading by character, word and line with VoiceOver's keys over the value,
  and the cursor's outline, are unverified and probably absent; (2) the rows' frames are
  estimated from the echo area's height, not the engine's boxes; (3) Zoom's
  follow-the-cursor is not served while VoiceOver is off (nothing is exposed then); (4)
  only the window with the keyboard is kept current, and only the selected window of it;
  (5) evil's visual selection is not the selected range, only the Emacs region; (6) no run
  with VoiceOver on has been made. A web page's own view keeps WebKit's accessibility.
  As found: nothing implemented `NSAccessibility`; VoiceOver read nothing of a frame.
- **D41 (R112; D38 reopened in part).** Three of the quit's steps are outside R112's
  bound. `SessionSaver::finish` joins the session writer with no bound
  (`shell/src/session.rs:311-314`), and `save_beside` writes on the loop's thread
  (`:321-330`): a session file on a volume that stopped answering (the owner's `~/.edom`
  is a link into another tree, decision 0039's owner files) holds the quit until launchd's
  `SIGKILL`; the auto-saves are on disk first, so the cost is the session, not text. The
  save writer's wait is its own 2 s (`SAVE_WAIT_LIMIT`, `core/src/files.rs:1269`), not
  what is left of `QUIT_STEPS_MAX` (`shell/src/app.rs:482-484`). After `app::run`
  returns, `main` drops the engine and waits 2.1 s more for programs
  (`shell/src/run.rs:1513-1514`), outside the 10 s, so the sum of the bounds is 5 + 0.5 x 3
  + 2 + 0.5 + 2.1 s plus the session's and the engine's drop, which nothing bounds. Found
  by reading.
- **D42 (R48, R99; files R95; fifth pass). The restart's save-all skips remote buffers.** Resolved (remote fixes, 2026-11-22): see remote-files D31. As found:
  The degraded mode's `s` (`shell/src/app.rs:1659-1663`) and `save-buffers-restart-edom`
  run `save_all_file_buffers` (`core/src/files.rs:1898-1918`), which saves only local
  visits: a modified remote buffer ([remote-files](../platform/remote-files.md)) is neither
  saved nor reported, and the restart goes on, so its changes are lost but for an auto-save
  file that `recover-file` cannot read (files D30, D31; remote-files D31, D32). Found by
  reading.

### Seventh pass (2026-11-24)

- **D44 (R120). The shell's log held panics only.** Resolved (round 7, 2026-11-24,
  SHELL-0008): `~/Library/Logs/edom/edom-shell.log` was last written on 2026-11-20
  because only panics and frame errors went there (`shell/src/panics.rs`), and the last
  panic was that day; every other message, the site data's seals among them, went to
  standard error, which goes nowhere in an app started from the Dock. The file was also
  1.8 MB and mode 0644, left by an older edom before R34 and R70; the next write turns it
  over, and the `.1` it becomes is now made 0600 as well. Now every `say!` line and R115
  failure is appended (time, addresses left out), and each site data restore and seal
  leaves a record (`restore_record`, `seal_record`, `shell/src/cookies.rs`;
  `OriginSet`, `SiteData::note_seal`, `webview/src/sitedata.rs`). Tests: R120's in §9.
- **D43 (R115). Failures that lose state are said only on standard error.** Resolved in
  part (round 7, 2026-11-24, SHELL-0007): the session not saved and its writer stopped
  (`shell/src/session.rs`), an undo history, the picks and the histories not written
  (`core/src/undo_history.rs`, `core/src/picks.rs`, `core/src/history/mod.rs`), the run
  without the one-edom lock (`shell/src/run.rs`), no panic log (`shell/src/panics.rs`) and
  quits not caught (`shell/src/app.rs`) are said through `edom_protocol::log::lost`, which
  keeps the first of each kind a run (at most 32) for `Editor::show_lost_state`; the shell's
  tick shows them in the echo area and `*Messages*`, those said before the window exists
  once it does. A `~/.edom` on a full or missing volume is shown through the session and
  undo history failures. Two runs no longer write trust or grants over each other's: each
  write reads the file again and applies only this run's changes since it last read or
  wrote it (`Trust::merge_saved`, `Grants::merge_saved`), so a directory or grant another
  run removed is not written back, and is no longer trusted or granted here either. Left:
  failures at a quit, when no frame is up (the session not taken, where its `.unsaved-`
  copy went, the last save failing), are still said only on standard error, not in the
  next start's notes; a grant merged away here is not taken back from the Lisp runtime
  until it restarts. Tests: those of R115 in §9. As found: Every message
  of `say!` goes to `edom_protocol::log`, whose one sink is standard error
  (`protocol/src/log.rs:1-8`, `:159`); a Finder-started app's standard error goes nowhere.
  Said only there: the session not saved (`shell/src/session.rs:195`, `:198`, `:295`,
  `:325`, and at a paused quit where its `.unsaved-` copy went, `:331-341`); an undo history
  not saved (`core/src/undo_history.rs:1053`); the picks and histories not written
  (`core/src/picks.rs:262`, `core/src/history/mod.rs:182`); the run without the one-edom
  lock (`shell/src/run.rs:1169`); panics not logged (`shell/src/panics.rs:246`); quit
  signals and the Dock's or a log out's quit not caught (`shell/src/app.rs:426`, `:434`). A
  `~/.edom` linked onto a volume that is full or gone loses the window layout, workspaces
  and every undo history at each save and at the quit with nothing shown; a lock that
  cannot be taken lets a second launch run beside the first, each writing the trust and
  grants it holds in memory over the other's (a trust the owner removed in one is written
  back by the other). The Lisp runtime's failure (`shell/src/startup.rs:224`), cookies
  (`shell/src/cookies.rs:324-327`) and auto-saves (`core/src/auto_save.rs:583`) are shown
  in edom, so the means exist. Found by reading.

### Eighth pass (2026-11-24)

- **D45 (R121; low). What VoiceOver was shown stays exposed.** `App::sync_accessible`
  returns at once while VoiceOver is off (`shell/src/app.rs:1103-1105`) and touches only
  the focused window (`:1106-1108`); `set_accessible` keeps each view's last values
  (`webview/src/mac.rs` `AxView::last`, `ax_update`) and nothing clears them. After
  VoiceOver goes off, or in a window that lost the keyboard, the text around point, the
  selection and the last message stay as the view's accessibility value, readable by any
  application with Accessibility access, until that window shows something else with
  VoiceOver on. A prompt's input is exposed whole (`core/src/accessibility.rs:94-99`,
  `leaf.text()`), not bounded as the text area is, and copied into a new `NSString` at
  each key while VoiceOver is on. Found by reading.
- **D46 (R122, R72; low). System text reaches the editor in degraded mode.** Resolved
  in part (round 8, 2026-11-24): `Wake::SystemText` hands text on only when
  `system_text_reaches_editor` (no quit asked for, not degraded). Left: winit's IME is not
  turned off when degraded mode begins. As found:
  `Wake::SystemText` (`shell/src/app.rs:2166-2174`) checks only `self.quit` before
  `App::system_text`, which sends the chords through `on_chord` to `Engine::key_at`
  (`shell/src/app.rs:863-868`); nothing looks at `self.guard.degraded()`, so text from
  the Character Viewer or Dictation is typed into the editor whose handling just panicked
  five times. `Ime` events are dropped in degraded mode (`on_degraded_window_event`), and
  winit's IME is left as it was when degraded mode began (`sync_ime` is not called
  there). Found by reading.
- **D47 (R123, R120; low). Traces and addresses in the log.** Resolved (round 8,
  2026-11-24): the traces (`EDOM_WEB_TRACE`'s messages, events and shares,
  `--frame-log`, `EDOM_TRACE_STALLS`, a script's steps) say through `trace!`, which
  writes standard error alone; `without_urls` replaces an address wherever its scheme
  starts in a word (after `=`, `:`, `(`, a quote) and up to the next blank of any kind,
  `data:` and `blob:` included. As found: `log_line` sends every
  `say!` line to the log (`shell/src/lib.rs`, `panics::log_said`), the traces' included:
  with `EDOM_WEB_TRACE` the first 100 characters of every message the page script sends
  and the `Debug` of every web event (titles, dialog texts, download errors) and shared
  item (`shell/src/web.rs:702-709`, `:351-355`); with `--frame-log` a line a frame
  (`shell/src/run.rs:1015-1027`, `:1517`), which turns the 1 MiB log over in minutes and
  with it the panic records. `without_urls` (`shell/src/panics.rs:621-642`) splits on
  spaces only and takes a word as an address only when everything before `://` is a
  scheme once leading punctuation is trimmed: `url=https://...`, `NSErrorFailingURLKey:
  https://...` written without a space, or an address after a tab or a line feed, is kept
  whole, query and all. Found by reading.
- **D44 reopened in part (R120, R115; low).** Resolved (round 8, 2026-11-24):
  `edom_protocol::log::lost` also hands its line to the record set with
  `set_lost_record`, which the shell sets to `panics::log_said` at start
  (`install_panic_log`), so the core's failures reach the log as the shell's do. As
  found: The R115 failures the core says
  (`edom_protocol::log::lost`: an undo history not written, `core/src/undo_history.rs:1054`;
  the picks, `core/src/picks.rs:263`; a history, `core/src/history/mod.rs:201`) go to
  standard error and wait for the echo area, but never reach the shell's log: only
  `edom_shell::lost_state` (`shell/src/lib.rs:25-28`) calls `panics::log_said`, and
  `edom_protocol::log` has no sink to the log outside tests (`set_sink`,
  `protocol/src/log.rs:159`). An app started from the Dock that fails to write an undo
  history at a quit, when no frame is left to show it, leaves no record anywhere. Found by
  reading.

### Ninth pass (2026-11-24)

D44, D46 and D47 were checked against the code. D44 holds: `install_panic_log` sets
`set_lost_record(panics::log_said)` (`shell/src/lib.rs:142-146`), and `lost` hands every
line to it before standard error (`protocol/src/log.rs:199-205`). D46 holds as far as it
was resolved: `Wake::SystemText` hands text on only when `system_text_reaches_editor`
(`shell/src/app.rs:2174-2180`); winit's IME is still left on when degraded mode begins.
D47 holds for the lines it names; three more are left (D48).

- **D48 (R123; ninth pass; low). Three traces still reach the log.** With
  `EDOM_WEB_TRACE`, `web {view}: PDF {url} in {path}` (`shell/src/web.rs:903-905`) and
  `web {view}: clicked, its window selected` (`:941-943`) go through `say!`, not
  `trace!`; the first keeps the PDF's file name in the log (`$TMPDIR/edom-pdf-PID/NAME`,
  the name the server suggested, `webview/src/pdf.rs:208`), a private page's included,
  though its address is replaced. With `EDOM_TRACE_STARTUP`, `startup_mark`
  (`shell/src/lib.rs:105-111`) writes each phase through `say!`. Found by reading.
- **D49 (R59, R87, R110, R113, R122; ninth pass; low). Tests of the shell's security
  gates do not cross the system's boundary.** R110's, R113's and R122's tests call the
  pure helpers (`secure_input_wanted`, `system_text_reaches_editor`) with booleans; no
  test shows secure event input turned on or system text dropped by the event loop
  (`Wake::SystemText`). R59's and R87's tests feed the core and the queue; the one test
  that sends Apple events from another application
  (`shell/tests/system_open.rs::apple_events_from_other_applications_are_refused_or_opened`)
  is ignored and run by hand. Found by reading.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D48** Resolved: the PDF, click and startup traces go through `trace!`.
- **D49** Still open.

### Twelfth pass (2026-11-28)

What other applications can hand edom was read again: the bundle claims only `http` and
`https` (`scripts/make-app.sh:123`), HTML at rank `Default` and PDF, plain text and source
code at `Alternate` (`:126-128`); it declares no `NSServices`, no scripting dictionary and
no entitlement, and is signed with the hardened runtime (`scripts/bundle-lib.sh:139-143`).
An Apple event's file is visited as `find-file` visits it, so a stranger's file opened
from the Finder or a mail attachment starts nothing a visit would not
(spec/security/grants-trust.md#R28); a PDF so opened is parsed by PDFKit in edom's process,
as a page's is (SEC-0099).

- **D50** Resolved (SEC-0176): the record keeps `record_message` of the message (first
  line, quoted text as `<hidden>`, at most 200 characters), the place and the backtrace;
  R37's message says the log can hold buffer text. Was: **(R124; low).** The hook `install_at` sets writes `{info}` whole
  (`shell/src/panics.rs:435-437`), cut only at `RECORD_TEXT_LIMIT` = 64 KiB (`:44`), and
  R37's message asks the owner to look at that log. The log is the owner's (mode 0600,
  R70), so no one else reads it unless he passes it on. Found by reading.

