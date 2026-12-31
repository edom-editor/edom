# Session and persisted files

## 1. Scope

This part owns the session (what of the editor survives a restart), the bytes of the session
file `session.sexp`, when it is saved and read, what happens to a file that cannot be read,
the backups `.bak.N`, the `.broken-` and `.unsaved-` files, the start marker and safe mode,
pausing automatic saving after a caught panic, and the exact format of the other small files
the core and the shell keep beside the session: `picks`, `history`, `grants`, `trust` and the
input-method caches `NAME-input.tsv`. The recent files, known projects and remote hosts are
kept inside the session file.

It does not own: what windows, workspaces and frames are, or how a saved layout is laid out
again (`spec/core/windows.md`; this file gives the bytes); the per-file undo histories
(`spec/core/transactions.md` §5.2); auto-save files and visiting (`spec/core/files.md`); the
cookie jars, web extension and permission files, the init files' sealed digest
`init.rkt.digest`, the seal's byte format (`docs/design/decisions/security.md`, SEC-0062 to
SEC-0066, SEC-0072); the bookmark package's files (`packages/bookmark`); the blocker's lists,
the terminal daemon's directory `ptyd/` and fetched packages `packages/` (their decisions).

## 2. Terms

- **Data directory**: the directory holding the session file; the application's is
  `~/Library/Application Support/edom` (mode 0700, made by the shell at start). Runs with
  `--no-session`, `--bench-keys`, `--script` or `--exit-after` have no session and no data
  directory unless told one; their in-memory state is lost at exit.
- **Session**: `edom_core::SavedSession`, taken by `Editor::session()`.
- **Session generation**: `Editor::session_generation()`, the wrapping sum of the count of
  session changes noted, the window-layout revision and the log's length.
- **Dirty**: the generation differs from the one recorded when the session was last saved or
  loaded.
- **Kept buffer**: a buffer of the loaded session that was not restored this run and is written
  back by every save (`SessionState::kept`).
- **Saving paused**: `Editor::saving_paused()` is set (SHELL-0002), after a caught panic.
- **Safe mode**: `Editor::safe_mode()` is set (SHELL-0003) and the session has not been
  restored since.
- **Atomic write**: as `spec/core/files.md` R13 for the core's `FileAccess`; the shell's own
  `edom_shell::session::write_atomic` is described in R16.
- **Wall time**: seconds since the Unix epoch by the system's clock (the editor clock for the
  core, `std::time::SystemTime` in the shell).

## 3. Interface

### Commands

| Command | Effect | Keys | Contract |
|---|---|---|---|
| `session-restore` | external | none | Read the session file (failing at once if it cannot be read), and, after `Restoring the session replaces the workspaces open now, and buffers with unsaved changes; go on? (yes or no) ` when a visiting buffer is modified, restore it (R8); in safe mode saving goes on. Says `Session restored` when there was nothing else to say. |
| `session-restore-workspace` | external | none | Ask `Restore workspace: ` with candidates `N NAME (K buffers)` / `N (K buffers)` (match required) and restore that workspace beside the others, without its guests. Says `Workspace N restored` or the notes. |
| `session-forget-unrestored` | local | none | Drop the kept buffers: `No buffer of the session was left unrestored`, `1 unrestored buffer forgotten`, `N unrestored buffers forgotten`. |
| `resume-automatic-saving` | external | none | Clear saving paused, and end safe mode's hold; says `Saving automatically again`. |
| `trust-directory`, `untrust-directory`, `list-grants`, `revoke-grant` | | | Owned by trust and grants (`docs/design/decisions/security.md`); they write the files of §5.5 and §5.6. |

### Mode line

The segment `safety` (left) shows `safe mode` (face `mode-line-warning`, a click runs
`session-restore`) and `saving paused` (face `mode-line-error`, a click runs
`resume-automatic-saving`).

### Rust API

- `edom_core`: `SavedSession` (`to_text`, `from_text`), `SavedWorkspace`, `SavedBuffer`,
  `SavedContent`, `SavedLayout`, `SavedWindow`, `SavedFrame`, `SavedFont`, `SavedModes`,
  `SessionLoad`, `SessionError`, `SESSION_VERSION` (1), `SESSION_TEXT_LIMIT` (262144 bytes),
  `SESSION_FILE_LIMIT` (16 MiB).
- `Editor::session()`, `restore_session(&SavedSession) -> Vec<String>`,
  `restore_session_workspace(&SavedSession, index)`, `save_session(path)`,
  `load_session(path) -> SessionLoad`, `session_generation()`, `session_is_dirty()`,
  `session_file()`, `set_session_file()`, `session_kept_count()`, `session_texts_too_large()`.
- `Editor::pause_saving(why)`, `saving_paused()`, `resume_saving()`, `set_safe_mode(why)`,
  `safe_mode()`, `session_saving_allowed()`.
- `Editor::set_picks_file`, `picks_flush`, `record_pick`, `pick_order`;
  `Editor::set_history_file`, `history_flush`; `Editor::set_grants_file`;
  `Editor::set_trust_file`, `trust_directory`, `untrust_directory`;
  `Editor::set_input_method_cache_dir`.
- `edom_core::fs::{keep_backups, backup_path, backup_due, move_aside_broken, BACKUPS}`,
  `FileAccess::{write_private, write_private_kept, keep_backups, move_aside_broken}`.
- `edom_shell::session::{load, options_without_loading, SessionSaver, write_atomic,
  unsaved_path, path_under, default_path, IDLE}`; `edom_shell::startup::{Marker, Phase,
  LastStart, SafeMode, choose, message, MARKER}`.

## 4. Behaviour

### What a session holds

- **R1.** `Editor::session()` MUST hold, in order: the row of workspaces; the index of the
  current workspace in the row; the frames (for each, the index of the workspace it shows and
  its screen rectangle if known); the recent files (at most 200), known projects (at most 100)
  and remote hosts, most recent first; the chosen theme and the light and dark themes (each only
  if set; `auto` is not written); the font only if it is not the default; the global vim marks
  `A`–`Z` as (name, path, line, column); the default input method by name.
- **R2.** For each workspace it MUST hold its name only if the owner named it; its buffers that a
  session keeps, in creation order (an empty `*scratch*` text buffer if none); then the kept
  buffers of that workspace unless a buffer visits that file now; the indices of its recently
  current buffers, most recent first; its window layout and selected window; and its guests
  (buffers of other workspaces its windows show) as (workspace index, buffer index). A window
  names a guest `g` as buffer index `B + g`, B the number of buffers listed. A workspace
  with an untouched starter scratch also records its buffer index.
- **R3.** A buffer MUST be kept as: a terminal by its shell's directory (with its terminal-daemon
  session id and host, if any); a page by its URL without query and fragment (not at all for a
  page of the `private` profile or an extension's own page; its profile if not `default`); a
  directory buffer by its directory; a visiting buffer by its file's path (not its text; unsaved
  changes are lost); else, unless it is a rendered form, a field-edit buffer, the undo
  visualizer or a package buffer whose package says not to keep it, by its text if at most
  262,144 bytes (UTF-8) and as `too-large` otherwise. A page buffer still named by its URL is
  named by the URL without query and fragment. A path or directory that is not valid UTF-8 MUST
  make the buffer not kept. Each kept buffer also holds its point (characters), its local vim
  marks `a`–`z` and those text modes that differ from what it starts with.
- **R4.** The minibuffer, buffers in no workspace, undo trees and unsaved changes to files MUST
  NOT be in a session.
- **R5.** The generation MUST change when a workspace or buffer is made, removed, renamed or
  switched to, a window layout changes, or a transaction is logged; moving point or scrolling
  alone MUST NOT change it.

### Restoring

- **R6.** `restore_session` MUST refuse, changing nothing, while a prompt is open (`A session is
  not restored while the minibuffer is active`) or when the session has no workspace (`The
  session holds no workspace`).
- **R7.** Otherwise it MUST replace every workspace with the session's: restore each
  workspace's buffers, each inside a panic guard; then the windows (which may show guests);
  then the frames (the frame that showed the current workspace first, else the first; a frame
  whose workspace index is out of range, or names one another frame shows, shows a restored
  workspace no frame shows, and is dropped when there is none, spec/core/windows.md#R69);
  remove the old workspaces; give
  names (a failed rename is the note `Workspace NAME lost its name: WHY`); start fetching the
  pages the current workspace's windows show (other restored pages are fetched when first
  shown); restore the theme and font (each only when the init files did not set it,
  decision 0035), recent files, projects, remote hosts, global marks and
  default input method (an unknown method name is ignored); and read each restored file's undo
  history. It MUST return one note per thing not brought back.
- **R8.** A buffer that cannot be restored MUST be noted `NAME was not restored: WHY`, and,
  when it is kept for the next save, `NAME was not restored: WHY; it stays in the session`. It is
  kept when: its restore panicked (`an internal error (logged)`); a text buffer could not be
  made; a file or directory could not be read and either it exists or its parent directory is
  missing too (a volume not mounted). It is not kept when: the file is gone from a directory
  that exists; a buffer visits that file already; a page's URL does not parse (`URL is not a URL:
  WHY`); a terminal could not be restored. A `too-large` buffer MUST come back empty with the
  note `The text of NAME was too large to keep; it is empty`. A nameless text buffer MUST be
  skipped silently.
- **R9.** A restored buffer's point MUST be the saved point clamped to its length in characters;
  only local marks `a`–`z` are set.
- **R10.** A workspace none of whose buffers came back MUST get an empty `*scratch*`; a window
  whose buffer index names nothing restored shows the workspace's first restored buffer
  (`spec/core/windows.md`).

### Loading the file

- **R11.** `load_session(path)` MUST record `path` as the session file and read at most 16 MiB.
  A file that does not exist MUST mean a first start: nothing restored, nothing said.
- **R12.** A file that could not be read at all (a directory, no permission, over 16 MiB) MUST
  be left where it is, `keep_file` set, and noted `Session P was not restored: WHY; this run's
  session is not saved`.
- **R13.** A file read but not understood (not UTF-8, a syntax error, not `(edom-session ...`,
  no `version`) MUST be renamed to `P.broken-S` (S the file system's clock in whole seconds since
  the epoch) and noted `Session P was not restored: WHY; it was moved to P'`; if the rename fails,
  `keep_file` is set and the note is `...; it is kept as it is and this run's session is not saved
  (WHY)`.
- **R14.** A file of a higher version MUST NOT be read or moved, `newer_version` set, and noted
  `Session P was not restored: written by a newer version (format V, this build reads 1)`.
- **R15.** A file understood but with no workspace MUST be noted `Session P holds no workspace;
  starting fresh` and not moved. All notes MUST be put in the echo area joined by `; `.

### Saving

- **R16.** The application MUST save the session through `SessionSaver`: when it is dirty,
  saving is allowed (R22), the file may be saved over (`!newer_version && !keep_file`), and no
  input has arrived for 1 s (`IDLE`, the monotonic clock; a dirty session that no input has
  touched starts the clock at the first look); and at quit whatever is dirty. The session is
  taken on the editor's thread and handed to a writer thread, which writes only the newest of
  the sessions waiting. Before each write the writer MUST keep backups (R18), then write with
  `edom_shell::session::write_atomic`: create the directory, then the core's
  `FileAccess::write_private` (`FileAccess::system()`): a new temporary file beside it
  (`O_EXCL`, so a link or file put there is never followed or truncated) of mode 0600, written,
  flushed and renamed over the file, then the directory flushed (SEC-0065). A failure MUST be written to standard error as
  `edom-shell: cannot save the session to P: WHY`. The quit MUST wait for the writer.
- **R17.** `Editor::save_session(path)` (the core's) MUST write the same text with
  `FileAccess::write_private_kept` (backups as R18, then atomic, mode 0600), creating the
  directory if missing, and record the generation (R31).
- **R18.** `keep_backups(path, new_len)` MUST, when `path` is a regular file and a backup is due,
  remove `path.bak.3`, rename `.bak.2` to `.bak.3` and `.bak.1` to `.bak.2` (missing ones
  skipped), and copy the file to `path.bak.1` with its permissions. A backup is due at the first
  backup of that path (by file system) in this process, when there is no `.bak.1`, when
  `.bak.1`'s modification time is at least 3,600 s old by the file system's clock, or when the
  old file has at least 4,096 bytes and the new length is less than half of it. A failed backup
  MUST NOT fail the write. The session, the bookmarks and the grants keep backups; no other file
  does.
- **R19.** While saving is not allowed, `SessionSaver` MUST NOT save while idle, and at quit
  MUST write the session instead to `P.unsaved-S` (S wall seconds) with R16's write, say on
  standard error `edom-shell: saving was paused (WHY); this run's session is in P'`, and remove
  all but the 3 newest `P.unsaved-*` files (by S). If taking the session panics, nothing is
  written (`edom-shell: the session could not be taken; nothing was saved`).
- **R20.** Unreadable or newer-version session files MUST never be written over (R12, R14).

### Pausing and safe mode

- **R21.** `pause_saving(why)` MUST record the first reason only; while paused, undo histories
  MUST NOT be written (`spec/core/transactions.md` R35); auto-save goes on
  (`spec/core/files.md` R45). `resume_saving` MUST clear it and end safe mode's hold.
- **R22.** Saving the session is allowed exactly when saving is not paused and either the run is
  not in safe mode or its session has been restored since (`session-restore` succeeded, or
  `resume-automatic-saving` ran).
- **R23.** A run with a session MUST, before loading the init files or the session, read the
  marker `DIR/starting` and then write its own (R16's write, mode 0600) saying `init N`, N being
  one more than the marker's count, or 1 if there was none; it MUST rewrite it as `restore N`
  before restoring the session and `drawing N` before drawing, and once the first frame is
  rendered (presented, or built for an occluded window) rewrite it as `running N` and remove it
  30 s later or at a quit, as spec/shell/app.md R27 and R104 say. A marker that exists but cannot
  be read or parsed counts as `init 1`.
- **R24.** Safe mode MUST be chosen when: a marker was found (`The last start did not reach the
  first frame (stopped while DOING)` or `The last N starts ...`, DOING `loading the init files`,
  `restoring the session` or `drawing its first frame`), and then the init files are left out too
  if it stopped at `init`; else `--safe` (`--safe was given`); else Option held at launch, which
  is looked at only in a run with a session (`Option was held at launch`). In safe mode the
  session MUST NOT be loaded, the session file is recorded, and the echo area says `Safe mode:
  WHY. The session was not restored[; the init files were not loaded either]: M-x session-restore
  brings it back (session-restore-workspace, one workspace at a time)`.

### Picks, history, trust, grants and input tables

- **R25.** `set_picks_file(file)` MUST flush and stop any writer, read at most 16 MiB of `file`
  (missing: empty), and parse it (§5.2). On success the picks are replaced and a writer thread
  `edom-picks` started; on failure the picks are kept in memory only, the file is not written,
  and the error is `file-error`, `The picks in P were not read: WHY; the file is kept as it is`.
  After each pick the whole text MUST be handed to the writer, which writes it 2 s after the last
  text handed over (each new one restarts the wait), at a flush, or when the editor goes.
- **R26.** `set_history_file(file)` MUST do the same for the browsing history (§5.3) with a
  0.5 s wait, thread `edom-history`, and on failure the error `history-error`, `The history in P
  was not read: WHY; it is kept as it is and pages visited now are remembered until edom quits`.
- **R27.** `set_trust_file(file)` MUST read at most 1 MiB (missing: nothing trusted) as UTF-8 with
  invalid bytes replaced, and take each line that, trimmed, is not empty, does not start with
  `#` and is an absolute path, resolving links. It is sealed like the grants and read once the
  seal is settled (`spec/security/grants-trust.md` R25, R31, SEC-0109). A read failure, or a
  file that does not open, MUST be the error `not-trusted`, `Cannot read the trusted
  directories from P: WHY`, trust nothing, and move the file aside (`P.broken-S`, R13's rule),
  never writing over it. `trust_directory(dir, true)` and `untrust_directory` MUST write the
  file whole, sealed, keeping backups (R18) (errors `not-trusted`, `Cannot write P: WHY`).
  The file is never seeded.
- **R28.** The grants file MUST be read only once the seal is settled (`spec`: SEC-0066):
  with a seal, its body must open (a file with no tag is refused, `The grants to Lisp packages in
  P were not used: WHY`); without one (tests) it is read as it is. Lines are §5.6's. Grants made
  before it was read are kept and the file written. Each write keeps backups (R18) and is sealed;
  while the seal is awaited nothing is written; with no key this run, nothing is written and the
  echo area says `The grants were not saved: there is no key this run (WHY)`.
- **R29.** An input method's table MUST be read from `DIR/NAME-input.tsv` (NAME lower-cased, at
  most 16 MiB, invalid UTF-8 replaced) when its first two lines are the header and the stamp of
  what it is built from (its own stamp, then a space and its parent's for a method that
  inherits); otherwise it is built and the cache written with `write_private` (mode 0600, R32).
- **R30.** A buffer whose content is none of the six kinds (a kind a newer build wrote) MUST be
  read as a placeholder (`SavedContent::Unknown`) that keeps its index, so the workspace's
  `recent`, its windows' `buffer` and other workspaces' `guests` still name the buffers they
  named; restoring MUST note it `NAME was not restored: a kind this build does not know` and
  not keep it (R8), and a window that named it shows the workspace's first restored buffer
  (R10).
- **R31.** The core's `save_session` MUST keep backups as the shell's saver does (R18), so a
  host that saves through the core API also has the `session.sexp.bak.1` that
  `resume-automatic-saving`'s documentation promises.
- **R32.** Input-method caches MUST be written mode 0600 like every other file in the data
  directory, though they hold only tables built from installed sources.
- **R33.** The session, the browsing history, the undo histories and the picks file MUST each
  be read when their version is at most the one this build writes, and refused when it is
  higher (the picks: `written by a newer version (format V, this build reads 1)`). The marker
  (§5.4), the trust file and the grants file have no version.
- **R34.** Safe mode MUST hold only the session file (R22, R24): undo histories are still
  written when a file is saved, as saving a file is the owner's own act and the history is
  that file's; `pause_saving` (after a caught panic) holds both (R21).

### Hardening (2026-11-21)

Regressions (each a past bug a rule must catch):

- **R35.** No session file MAY make every start fail. A panic while one buffer is restored is
  caught (R8, kept); a panic anywhere else in a restore at start, an abort or a hang leaves the
  marker at `restore N` (R23), so the next start is in safe mode without the session (R24),
  and that start MUST reach its first frame whatever the file holds (FILES-0017, SHELL-0003;
  the bug of a session that panicked at restore and failed every start).
- **R36.** An entry of a list that other entries name by index MUST keep its index whether or
  not it is read or restored: a buffer of an unknown kind (R30), a nameless text buffer, one
  whose restore failed or panicked. An index that names nothing restored (`recent`, a
  window's `buffer`, `selected`, `current`, a guest's workspace or buffer, a frame's
  `workspace`) MUST NOT name another entry: windows show the first restored buffer (R10),
  `recent` and guests drop it, `current` past the end is the last workspace (d0571e4d,
  3fd3fac4).
- **R37.** A file's head is a literal of its format (`edom-session`, `edom-picks`,
  `edom-history`, `edom input-method cache`, `edom-undo-history`, the `#` first lines of
  `trust` and `grants`), never derived from a crate, package or product name. Changing a head
  is a format change: the version goes up and the reader MUST still read every older head it
  wrote (the bug of a package rename that changed the bookmark file's header so it could not
  be read, 9ede0dcc).
- **R38.** Every write of a file of this part (session, `.unsaved-`, `starting`, `picks`,
  `history`, `trust`, `grants`, input caches) MUST go through a temporary file created new
  (`O_EXCL`) in the file's directory and a rename, so that a link or file planted beside the
  file is never followed or truncated (c5418fcd, SEC-0065).

Links, names and atomicity (attacker: another process of the same user planting files in the
data directory; out of scope by the threat model, narrowed where cheap):

- **R39.** A link planted at a file's own name in the data directory MUST NOT be followed by a
  write: the rename replaces the link. (The data directory itself MAY be a link.)
- **R40.** A backup `.bak.1` MUST be created new (`O_EXCL`), so that a link or file at its name
  made between the check and the copy is not written through; a backup has the mode of the
  file it copies (0600 for every file here).
- **R41.** Moving a file aside (`.broken-S`, R13, R27) and writing beside it (`.unsaved-S`,
  R19) MUST NOT replace an existing file of that name: when the name is taken, `-2`, `-3`, ...
  is appended. `.broken-` files are never removed by edom.
- **R42.** Each write is atomic for a crash or kill at any point: the reader finds the old file
  or the new one whole, plus at most a `.NAME.edom-PID-N.tmp`, which no write reuses. A crash
  between the backup rotation and the copy (R18) loses at most the oldest backup, never the
  file. A crash while the marker is written leaves the old marker or the new one; either still
  counts as an unfinished start.
- **R43.** The marker MUST be read with the core's bounded, non-blocking read (at most 4 KiB):
  a FIFO, device, directory or larger file at `starting` counts as `init 1` without
  blocking the start. Its count saturates at `u32::MAX`.

Bounds on what is read (a session file is at most 16 MiB, R11, nested at most 128, §5.1):

- **R44.** Names restored (workspaces', buffers') MUST be cleaned as names made in the run are:
  control characters become spaces and a name is cut to 300 characters (as titles, SEC-0101),
  before anything shows them or names a buffer by them.
- **R45.** At most 32 frames are restored; the rest are dropped with the note `N frames of the
  session were not restored`. A frame's `rect` MUST be brought onto a screen: at least 200 by
  120 logical points, and its top-left inside some screen's visible area (otherwise the main
  screen's centre).
- **R46.** A restored font is clamped as `set_font` clamps a typed one: 4 to 200 points,
  weight 100 to 900, line spacing at most 64 (`core/src/font.rs:131`).
- **R47.** Positions restored (`point`, a window's `point` and `start`, local marks) are
  clamped to the buffer's length in characters; a global mark's line and column to the file
  as visited. Numbers past `i64` or negative read as 0 (§5.1) or drop the entry.
- **R48.** At most 200 recent files, 100 projects and 20 remote hosts are taken, in the
  file's order; a remote host that is not a host name (`valid_host`: 1 to 255 bytes of
  `[A-Za-z0-9._@:%\[\]-]`, not starting with `-`) is dropped.
- **R49.** A restored `(text ...)` is at most the file's bound (16 MiB); one over
  `SESSION_TEXT_LIMIT` (256 KiB) is restored as it is and written back as `too-large` at the
  next save (R3).
- **R50.** A restore of `W` workspaces and `B` buffers costs the editor's thread time linear in
  `W + B` plus the files read (each at most 8 MiB, `spec/core/files.md` R4); no page is
  fetched on the editor's thread and only the current workspace's shown pages are fetched at
  start (R7).
- **R51.** A restored page's URL MUST be held to the rules of a URL the owner types
  (`spec/web/browser.md`: schemes, local hosts from public pages, SEC-0096); a URL refused
  there is noted `NAME was not restored: WHY` and not kept.

Writers:

- **R52.** A panic on the session writer thread (taking the text, a backup, the write) MUST be
  caught: the save is reported on standard error and the thread goes on to the next session;
  `edom-shell: the session writer has stopped` is said only when the thread is gone.
- **R53.** The shell creates the data directory with mode 0700 (§2); a writer that has
  to create it again (removed while running) MUST create it 0700, not by the umask.

Principals:

- **R54.** `session-restore`, `session-restore-workspace`, `session-forget-unrestored` and
  `resume-automatic-saving` MUST NOT run for a guarded package, its hooks and timers, or the
  remote-control client (`core/src/principal.rs`'s edits-only list does not hold them); no
  protocol message reads or writes a file of this part.
- **R55.** The savehist file `minibuffer-history` (`spec/input/minibuffer.md` R71) lives in
  the data directory and is written as R38 says, mode 0600, at most 16 MiB read.


### Hardening, second pass (2026-11-21)

- **R56.** Names restored (R44) MUST be cleaned by the same function as names a page or
  program chooses in the run (`shown_name`, SEC-0101; `spec/core/files.md` R67): format
  characters (bidirectional controls, zero widths) removed as well as control characters made
  spaces. A buffer named after a repository's file `invoice\u{202E}fdp.exe` and saved in the
  session MUST NOT come back with the override in its name (D10).
- **R57.** A backup (R18) MUST be whole or absent after a crash at any point: `.bak.1` is
  written as R13 of `spec/core/files.md` writes (a new temporary file, flushed, renamed), not
  copied in place. A partial `.bak.1` is otherwise the newest backup, the one
  `resume-automatic-saving`'s documentation points the owner to (D11; R42's "loses at most the
  oldest backup" holds only then).
- **R58.** At a quit the shell MUST, each part guarded: wait for the session writer (R16), then
  flush the history, picks and savehist writers, then finish the save writer and write the undo
  histories (`shell/src/app.rs:375-390`). A kill or power loss instead loses at most: the
  session since its last idle save, the picks of the last 2 s, the history of the last 0.5 s,
  and the edits auto-save had not yet written (`spec/core/files.md` R44); never a whole file
  (R42).

Seams (each stated once in the file named):

- **R59.** A buffer remote control opened and still holds MUST NOT become the owner's by a
  save and a restore: that rule is `spec/platform/remote-control.md` R100, open there as D18
  (`core/src/session.rs` reads no hold). R3 and R7 here MUST change with it.
- **R60.** No secret is written to a file of this part: the minibuffer is never kept (R4), a
  visiting buffer is kept by its path and never its text (R3), and a secret prompt's input is
  readable by no part (`spec/input/minibuffer.md` R86). A text buffer's text is kept whatever
  it holds (R3); a package that shows a secret in a buffer without a file MUST say not to keep
  it (R3's package exception).
- **R61.** A PDF buffer is kept as `spec/web/pdf.md` R107 says: a file's by its path (it
  comes back as a PDF buffer by visiting it), a page's download not at all; never its text.
  (Seam: before 2026-11-22 every PDF's extracted text was kept as R3's text.)

### Hardening, third pass (2026-11-22)

- **R62.** *Wall time never chooses which file goes.* Pruning the `.unsaved-S` files (R19)
  MUST NOT remove the file this quit has just written, and MUST order the others by when
  they were written as this run can tell (their modification times, then S) rather than by
  S alone: a quit while the wall clock is behind (after a reset, at or before the epoch, where
  S is 0) otherwise writes the session and removes it at once. Likewise a backup's age (R18)
  MUST count a `.bak.1` stamped in the future as due, so that a clock put back does not stop
  the hourly backup until it catches up. (D12.)
- **R63.** *A downgrade keeps what it does not know.* An entry R30 reads as a placeholder (a
  kind a newer build wrote) MUST be written back as it was read, its s-expression whole, at
  the index it had, so that a run of an older edom between two runs of a newer one does not
  drop the newer one's buffers from the session; unknown fields of a known entry (§5.1's
  "passed over") SHOULD be kept likewise. (D13.)
- **R64.** *One session file, one writer.* The one-edom lock (`spec/shell/app.md#R10`)
  guards a lock path, not the session file: a run given `--session-file P` takes no lock, and
  `$EDOM_INSTANCE_LOCK` moves the owner's lock off the data directory. Whatever the flags, two
  live edom processes MUST NOT both save to one session file: a run MUST hold an exclusive
  lock on the session file it will save to (`flock` on `P.lock` beside it, for the run), and
  a run that cannot take it MUST NOT save its session over P and says so once (`Session P is
  in use by another edom; this run's session is not saved`), as R12 keeps a file it could not
  read. (D14.)

### Hardening, tenth pass (2026-11-24)

- **R65.** *A page's address is kept without its user name and password.* R3 keeps a page
  by its URL without query and fragment; it MUST also be kept without its userinfo (the
  `user:password@` of `https://user:password@host/`), as the browsing history keeps it
  (`history_url`) and as every name and message shows it (spec/web/browser-security.md#R12).
  A password typed or pasted into an address is otherwise written in plain text to the
  session file, its backups and every `.unsaved-` copy, against R60. (D15.)


## 5. State and persistence

All files below are UTF-8 text. Unless said, they are in the data directory. The s-expression
syntax is the protocol's (`docs/reference/protocol.md` §3); `STRING` is a protocol string,
`NAT` a non-negative decimal integer, `SYM` a bare symbol.

| File | Writer | Mode | Atomic | Backups | Format |
|---|---|---|---|---|---|
| `session.sexp` | shell (R16), core (R17) | 0600 | yes | 3 | §5.1 |
| `session.sexp.bak.1`–`.bak.3` | R18 | as the file | copy | — | as the file |
| `session.sexp.broken-S` | R13 | as it was | rename | — | as it was |
| `session.sexp.unsaved-S` | R19 | 0600 | yes | — | §5.1 |
| `starting` | shell (R23) | 0600 | yes | — | §5.4 |
| `picks` | `edom-picks` | 0600 | yes | — | §5.2 |
| `history` | `edom-history` | 0600 | yes | — | §5.3 |
| `trust` | core (R27) | 0600 | yes | — | §5.5, sealed |
| `grants` | core (R28) | 0600 | yes | 3 | §5.6, sealed |
| `NAME-input.tsv` | input methods | 0600 | yes | — | §5.7 |
| `minibuffer-history` | savehist (R55) | 0600 | yes | — | `spec/input/minibuffer.md` |
| `undo-history/` | `spec/core/transactions.md` | 0600 | yes | — | there |
| `auto-save/` | `spec/core/files.md` | 0600 | yes | — | there |

### 5.1 `session.sexp`

Written pretty-printed: a list whose flat text would pass column 88 (counting its indentation)
and that has more than one element puts each element after the first on its own line, indented
one more than its opening parenthesis; the file ends with a newline. Reading ignores layout.

```
session    = "(edom-session" (version) (current) *workspace [frames]
             [recent-files] [projects] [remote-hosts]
             [theme] [theme-light] [theme-dark] [font] [input-method] [gmarks] ")"
version    = "(version" NAT ")"                 ; 1
current    = "(current" NAT ")"                 ; index in the row
workspace  = "(workspace" [name] [placeholder] "(buffers" *buffer ")" "(recent" *NAT ")"
             "(selected" NAT ")" "(windows" layout ")" [guests] ")"
name       = "(name" STRING ")"
placeholder = "(placeholder" NAT ")"            ; index of the untouched workspace starter
buffer     = "(buffer" name content "(point" NAT ")" [profile] [ptyd] [host]
             [lmarks] [modes] ")"
content    = "(file" STRING ")" / "(page" STRING ")" / "(text" STRING ")" / "(too-large)"
           / "(terminal" STRING ")" / "(directory" STRING ")"
           / "(unknown)"                         ; R30's placeholder, never restored
profile    = "(profile" STRING ")"
ptyd       = "(ptyd" STRING ")"
host       = "(host" STRING ")"
lmarks     = "(marks" 1*("(" STRING NAT ")") ")"          ; one-character name, position
modes      = "(modes" ["(visual-line" BIT ")"] ["(auto-fill" BIT ")"] ["(fill-column" NAT ")"]
             ["(visual-fill" BIT ")"] ["(visual-fill-width" NAT ")"]
             ["(visual-fill-center" BIT ")"] ["(line-numbers" BIT ")"] ")"
layout     = "(window (buffer" NAT ") (point" NAT ") (start" NAT "))"
           / "(split" ("columns" / "rows") 1*("(" SHARE layout ")") ")"
SHARE      = NAT                                 ; millionths of the split
guests     = "(guests" 1*("(" NAT NAT ")") ")"   ; workspace index, buffer index
frames     = "(frames" 1*frame ")"
frame      = "(frame (workspace" NAT ")" ["(rect" INT INT NAT NAT ")"] ")"  ; x y width height
recent-files = "(recent-files" 1*STRING ")"     ; likewise projects, remote-hosts
theme      = "(theme" STRING ")"                 ; likewise theme-light, theme-dark
font       = "(font" ["(family" STRING ")"] "(size" NAT ")" "(weight" NAT ")"
             "(line-spacing" NAT ")" ")"         ; size in tenths of a point
input-method = "(input-method" STRING ")"
gmarks     = "(marks" 1*("(" STRING STRING NAT NAT ")") ")"  ; name, path, line, column
BIT        = "0" / "1"
```

Positions (`point`, `start`, mark positions) are 0-based character offsets; mark lines and
columns are those evil keeps (`spec/core/text.md`). Empty lists are left out (`frames`,
`recent-files`, `projects`, `remote-hosts`, `guests`, `marks`, `modes`).

Reading (`SavedSession::from_text`): fields are found by tag, the first occurrence wins, in any
order; unknown fields are ignored; a missing number reads as 0, a missing list as empty; a
missing or unparsable `windows` reads as one window on buffer 0; a `theme` of `"auto"` reads as
none; a `fill-column` or `visual-fill-width` of 0 reads as none; a mark or guest that is not of
the right shape is dropped; a buffer whose content is none of the six kinds (a kind this build
does not know) is read as R30's placeholder. Only a missing `edom-session` head, a missing `version`, a syntax
error (including nesting deeper than 128) or a version above 1 make the file unreadable.

### 5.2 `picks`

```
picks  = ";; What the owner picked from lists (decision 0049). Written by edom.\n"
         "(edom-picks (version 1) (seq " NAT ")" *("\n  " list) ")\n"
list   = "(list " STRING *(" (" STRING " " NAT " " NAT " " NAT ")") ")"
                 ; text, sequence, last pick (wall seconds), uses
```

Lists are written sorted by name. Reading drops every line whose trimmed start is `;;`, then
parses; the version MUST be at most 1 (a higher one is an error, R33); unknown items are ignored; a pick
not of four fields of the right kinds is dropped; picks older than 365 days are forgotten and a
list keeps at most 200, the most recent (decision 0200; `uses` is kept but orders nothing);
a list left empty is dropped; at most 100 lists are kept (the least recently picked goes).

### 5.3 `history`

```
history = "edom-history " NAT "\n" *(entry "\n")
entry   = NAT TAB NAT TAB NAT TAB URL TAB [TITLE]   ; first visit, last visit (wall seconds), visits
```

Entries are written most recent last visit first, ties by URL. A title has control characters
made spaces, at most 300 characters, trimmed. Reading requires a first line `edom-history V`
with V ≤ 1; a line with fewer than four tab-separated fields, a number that does not parse, a
URL that does not parse or one already seen is skipped. At most 10,000 entries are kept in
memory, the lowest frecency going first.

### 5.4 `starting`

One line: `PHASE " " N "\n"`, PHASE one of `init`, `restore`, `drawing`, N ≥ 1 the number of
starts in a row that have not finished, this one included. Read by whitespace-separated words;
an unknown phase or no first word makes it unparsable (R23); a missing or bad N reads as 1.

### 5.5 `trust`

```
trust = "# edom: directories whose code may run (trust-directory). One absolute path per line.\n"
        *(PATH "\n")                     ; sorted, links resolved
```

No version (the seal's tag line follows the body). Lines are read as R27 says.

### 5.6 `grants`

The body, before sealing (with no seal it is the whole file):

```
grants = "# edom: what the owner granted Lisp packages (list-grants, revoke-grant). Written by edom.\n"
         *(KIND TAB PACKAGE TAB TARGET "\n")
KIND   = "process" / "net" / "file" / "code" / "command"
```

A grant whose package or target is empty or holds a tab, line feed or carriage return is not
written. Reading skips lines starting with `#` or blank, lines with fewer than three fields
(the third field takes the rest of the line) and unknown kinds. The sealed form is the host's
(`shell/src/cookies.rs`, `VaultSeal`; SEC-0066).

### 5.7 `NAME-input.tsv`

```
cache = "edom input-method cache 1\n" STAMP "\n" *(KEY *(TAB TRANSLATION) "\n")
```

Fields escape `\` as `\\`, tab as `\t`, line feed as `\n`, carriage return as `\r`; on reading
any other `\c` is `c`. A cache whose table is empty is not used.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| (note) | R6–R15's notes | restore and load |
| `file-error` | `This run has no session file` / `The session file is not UTF-8` / `not a session: WHY` / `written by a newer version (...)` / the file system's message | `session-restore`, `session-restore-workspace` |
| `file-error` | the file system's message | `save_session` |
| `file-error` | `The picks in P were not read: WHY; the file is kept as it is` | R25 |
| `history-error` | `The history in P was not read: ...` | R26 |
| `not-trusted` | `Cannot read the trusted directories from P: WHY` / `Cannot make D: WHY` / `Cannot write P: WHY` | R27 |
| (echo) | `The grants were not saved: WHY` / `The grants to Lisp packages in P were not used: WHY` | R28 |
| (stderr) | `edom-shell: cannot save the session to P: WHY`, `edom-shell: the session writer has stopped`, `edom: cannot write the picks to P: WHY`, `edom: cannot write the history to P: WHY`, `edom-shell: STARTING: WHY` | writers |

## 7. Security

- Every file here is the owner's: written mode 0600 (input caches included, R32) in a 0700 directory.
  The session holds scratch text and page URLs, so page URLs lose query and fragment and private
  pages are not kept (P-10, SEC-0007).
- Each file is untrusted input on reading (another process of the owner may write it): size
  limits (session, picks, history, inputs 16 MiB; trust, grants 1 MiB), s-expression nesting at
  most 128, unknown fields ignored, and a restore that never fails as a whole (R7, R8). A
  restore reads files and starts terminals, but fetches no page on the editor's thread.
- The grants file can make a package run programs and reach the network, so it is sealed
  (SEC-0066); so is the trust file, which lets directories' code run (SEC-0109).
- Restored terminals and LSP/direnv work started by restored buffers ask for trust as usual
  (`spec/core/files.md` R49).

By attacker (`docs/threat-model.md`):

- **Another process of the same user** (out of scope, narrowed): it can write any file here.
  It MUST NOT make every start fail (R35), block a start (R43), make a write land elsewhere
  through a link (R38, R39, R40), destroy an earlier broken or unsaved file (R41), open
  unbounded windows (R45), or have a grant or trust taken from an unsealed file (R27, R28).
  It can make edom open files, fetch the current workspace's shown pages (R51) and ssh to a
  host the owner's ssh reaches (R48): what the owner's own session could do.
- **A malicious file or repository** reaches this part only through names and paths the
  session records: names are cleaned when restored (R44), paths are visited by the rules of
  `spec/core/files.md`, and a page URL by those of a typed one (R51).
- **A guarded package or the remote-control client** cannot run this part's commands (R54) and
  reads none of its files.

## 8. Performance

- Taking a session is on the editor's thread and copies the text of buffers without a file (at
  most 256 KiB each); turning it into text and writing it are on the writer thread (WS-0017;
  `shell/src/session.rs::tests::what_a_save_costs`, ignored, prints the parts).
- `session_generation` costs three additions, so it may be asked after every key.
- Restoring reads every file of the session on the editor's thread at start; not bounded beyond
  the per-file size limit (8 MiB, `spec/core/files.md` R4). Not measured here.
- The picks and history writers write the whole file after their wait; not measured.
- A restore is linear in the session's entries plus the files it reads (R50); a 16 MiB file
  can name about half a million workspaces or buffers, and the files are read one after
  another on the editor's thread at start. No bound beyond that; not measured.

## 9. Conformance

| Rule | Test |
|---|---|
| R1–R3 | `core/tests/session.rs::a_session_holds_the_row_the_windows_and_what_brings_each_buffer_back`, `::pages_are_kept_without_query_or_fragment_and_private_ones_not_at_all`, `::text_over_the_limit_is_not_kept`, `::the_font_is_kept_and_the_default_left_out`, `::the_theme_chosen_is_kept_and_auto_is_left_out` |
| R4 | `core/tests/session.rs::a_session_comes_back_through_text` (undo not kept), `::restoring_replaces_what_was_there_and_keeps_only_what_a_session_holds` |
| R5 | `core/tests/session.rs::saving_goes_through_the_file_system_and_clears_the_dirty_flag`, `shell/src/session.rs::tests::the_session_is_saved_when_idle_and_on_quit_and_restored_at_the_next_start` |
| R7 | `core/tests/session.rs::a_session_comes_back_through_text`, `core/tests/session.rs::an_init_files_font_wins_over_the_sessions`, `core/tests/session.rs::a_restored_session_is_the_session` (property test), `core/tests/undo_tree.rs::a_session_restores_files_with_their_histories` |
| R7 (frames) | `core/tests/frames.rs::a_session_makes_at_most_one_frame_per_workspace` |
| R7 (pages) | `core/tests/session.rs::a_page_comes_back_by_its_url_and_is_fetched_when_first_shown`, `::with_a_web_host_a_restored_page_is_opened_in_a_web_view` |
| R8 | `core/tests/session.rs::a_file_that_is_gone_is_left_out_and_said`, `core/tests/data_safety.rs::a_buffer_whose_restore_panics_is_skipped_said_and_kept_in_the_session`, `core/tests/data_safety.rs::a_file_on_a_volume_not_mounted_stays_in_the_session_and_a_deleted_one_goes` |
| R10 | `core/tests/session.rs::a_workspace_whose_buffers_are_all_gone_gets_a_scratch_buffer` |
| R11–R15 | `core/tests/session.rs::a_missing_unreadable_or_newer_session_file_starts_fresh`, `core/tests/data_safety.rs::a_session_that_cannot_be_understood_is_moved_aside`, `core/src/fs.rs::tests::a_broken_file_is_moved_aside`, `shell/src/session.rs::tests::an_unreadable_session_is_moved_aside_and_not_saved_over`, `::a_session_from_a_newer_version_is_never_written_over` |
| §5.1 reading | `core/tests/session.rs::unknown_fields_are_passed_over_and_missing_ones_get_defaults` |
| R30 | `core/tests/session.rs::a_buffer_of_an_unknown_kind_keeps_the_indices_after_it`, `::unknown_fields_are_passed_over_and_missing_ones_get_defaults` |
| R16 | `shell/src/session.rs::tests::the_session_is_saved_when_idle_and_on_quit_and_restored_at_the_next_start`, `::saves_that_pile_up_are_written_once_and_the_last_one_wins`, `::the_session_file_is_the_owner_s_alone`, `::the_session_is_written_through_no_link_put_beside_it` |
| R17 | `core/tests/session.rs::a_session_comes_back_through_text` (mode 0600), `::saving_goes_through_the_file_system_and_clears_the_dirty_flag` |
| R31 | `core/tests/data_safety.rs::the_cores_own_session_save_keeps_backups_too` |
| R32 | `core/src/input_method/mod.rs::tests::a_child_takes_its_parents_pairs_and_the_tables_are_cached` (mode 0600) |
| R33 | `core/src/picks.rs::tests::a_picks_file_of_this_version_or_older_is_read_and_a_newer_one_is_not`, `core/tests/session.rs::a_missing_unreadable_or_newer_session_file_starts_fresh`, `core/src/history/mod.rs::tests::a_newer_file_or_another_file_is_not_read` |
| R34 | Unchecked (no test saves a file in safe mode). |
| R18 | `core/src/fs.rs::tests::kept_files_have_three_backups_made_once_a_run_an_hour_or_when_they_shrink`, `core/src/fs.rs::tests::backups_are_due_on_the_first_write_hourly_and_when_a_file_shrinks`, `core/tests/data_safety.rs::the_session_bookmarks_and_grants_are_kept_as_backups`, `shell/src/session.rs::tests::the_file_saved_over_is_backed_up` |
| R19, R21, R22 | `shell/src/session.rs::tests::after_a_caught_panic_the_session_is_not_saved_over`, `core/tests/data_safety.rs::saving_is_paused_until_the_owner_says_to_go_on`, `core/tests/data_safety.rs::undo_histories_are_not_written_while_saving_is_paused` |
| R22, R24 (restore) | `shell/src/session.rs::tests::safe_mode_leaves_the_session_file_until_it_is_restored` |
| R23 | `shell/src/startup.rs::tests::a_start_that_finishes_leaves_no_marker`, `::starts_that_do_not_finish_are_counted_and_say_where_they_stopped` |
| R24 | `shell/src/startup.rs::tests::safe_mode_comes_from_the_last_start_the_flag_or_option` |
| R25, §5.2 | `core/src/picks.rs::tests::the_file_reads_back_what_was_written`, `::the_most_recent_come_first_however_often_the_others_were_picked`, `::old_picks_are_forgotten`, `::a_list_keeps_at_most_its_share`, `core/tests/picks.rs` |
| R26, §5.3 | `core/src/history/mod.rs::tests::the_file_reads_back_what_was_written`, `::a_newer_file_or_another_file_is_not_read`, `::titles_lose_their_control_characters`, `core/tests/history.rs` |
| R27, §5.5 | `core/tests/trust.rs`, the distribution's the_trust_file_is_sealed_and_a_plain_one_is_taken_only_once |
| R28, §5.6 | `core/src/grants.rs::tests::file_grants_cover_what_is_below_and_the_file_round_trips`, `core/tests/grants.rs` |
| R29, §5.7 | `core/src/input_method/table.rs::tests::the_cache_round_trips_and_knows_its_source`, `core/src/input_method/mod.rs::tests::a_child_takes_its_parents_pairs_and_the_tables_are_cached` |

The rows naming a whole test file (`core/tests/picks.rs`, `history.rs`, `trust.rs`,
`grants.rs`) were not pinned to single tests here.

**No test checks:** R6 (both refusals); R7's frame order and out-of-range frame workspace, the
failed-rename note, the unknown input method; R8's nameless text buffer and unparsable URL; R9;
R12's note text (the keep-file case is tested); the stderr message,
the quit's wait; R19's pruning to 3 `.unsaved-` files and the panic case; R23's `drawing` phase
and the unparsable-marker case; R25's and R26's write delay and restart of the wait; R27's error
when the file cannot be read; R28's messages; R29's stamp mismatch and empty table; the
pretty-printing width (88) beyond the test's `< 120` check; `session-restore-workspace`'s
candidates; `session-restore`'s question.

### New rules (2026-11-21)

| Rule | Test |
|---|---|
| R35 | `core/tests/data_safety.rs::a_buffer_whose_restore_panics_is_skipped_said_and_kept_in_the_session` (one buffer); `shell/src/startup.rs::tests::starts_that_do_not_finish_are_counted_and_say_where_they_stopped` (the marker). A panic outside a buffer's restore leading to safe mode: untested end to end. |
| R36 | `core/tests/session.rs::a_buffer_of_an_unknown_kind_keeps_the_indices_after_it` (unknown kind); the other dropped entries and out-of-range indices: untested. |
| R37 | Untested here (the bookmark file's head: `packages/bookmark` tests). |
| R38 | `shell/src/session.rs::tests::the_session_is_written_through_no_link_put_beside_it` (the session only). |
| R39 | `core/src/fs.rs::tests::a_link_at_a_private_files_name_is_replaced_not_followed` |
| R40 | `core/src/fs.rs::tests::a_copy_never_writes_through_a_link_at_its_name` |
| R41 | `core/src/fs.rs::tests::two_files_moved_aside_in_one_second_keep_both`, `shell/src/session.rs::tests::two_quits_in_one_second_keep_both_unsaved_sessions` |
| R42 | Untested. |
| R43 | `shell/src/startup.rs::tests::a_fifo_at_the_marker_does_not_hang_the_start` |
| R44 | `core/tests/frames.rs::restored_names_lose_control_characters_and_are_cut_to_300` |
| R45 | `core/tests/frames.rs::at_most_32_frames_are_restored_and_the_rest_noted`, `shell/src/app.rs::tests::a_restored_frame_is_brought_onto_a_screen` (the arithmetic; the screens are winit's, the visible area taken as the whole screen) |
| R46 | Untested for a restored font. |
| R47 | `core/tests/session.rs` checks R9's point only; the rest untested. |
| R48 | Untested. |
| R49 | Untested. |
| R50 | Untested. |
| R51 | Untested. |
| R52 | Untested (the writer catches a panic now: D8 resolved by reading). |
| R53 | `shell/src/session.rs::tests::a_missing_data_directory_is_made_the_owners_alone` (the shell's writer; the core's `save_session` uses `create_private_dir_all` too) |
| R54 | Untested for these command names (the edits-only list's own tests are `spec/security/principals.md`'s). |
| R55 | Untested here. |

Untested new rules: 10 of 21 (R35, R36, R38 and R47 in part).

Second pass (2026-11-21):

| Rule | Test |
|---|---|
| R56 | `core/tests/frames.rs::restored_names_lose_format_characters` |
| R57 | Untested (`RealFs::copy_file` writes a temporary file, flushes it and links it in; a crash cannot be injected). |
| R58 | Untested (read from the code). |
| R59 | Untested (fails today: remote-control D18). |
| R61 | `core/tests/pdf.rs::no_pdf_is_kept_in_the_session_as_its_text` |
| R60 | `core/tests/session.rs::restoring_replaces_what_was_there_and_keeps_only_what_a_session_holds` (the minibuffer); the rest are the cited rules' tests. |

Untested second-pass rules: 4 of 5.

Third pass (2026-11-22):

| Rule | Test |
|---|---|
| R62 | `shell/src/session.rs::tests::pruning_never_removes_the_session_this_quit_wrote` (the `.unsaved-` files; the backup's age unchecked) |
| R63 | Untested (`core/tests/session.rs` reads an unknown kind as a placeholder, R30, and does not save it back). |
| R64 | Untested. |
| R65 | `core/tests/session.rs::a_pages_user_name_and_password_are_never_written` (the editor's saver; the app's writer calls the same `scrub_kept_sessions`; `.unsaved-` copies are written from the session, which keeps none) |

Untested third-pass rules: 3 of 3.

### Tests to tag

Tagged today: `core/tests/session.rs` (two R30 tests), `core/tests/data_safety.rs` (R17, R31),
`core/src/picks.rs` (R33), `core/src/input_method/mod.rs` (R29, R32), `shell/src/session.rs`
(two R16 tests). These check a rule and carry no `// spec: core/session#Rn` comment:

- `core/tests/session.rs::a_session_holds_the_row_the_windows_and_what_brings_each_buffer_back`, `pages_are_kept_without_query_or_fragment_and_private_ones_not_at_all`, `text_over_the_limit_is_not_kept`, `the_font_is_kept_and_the_default_left_out`, `the_theme_chosen_is_kept_and_auto_is_left_out` (R1 to R3)
- `core/tests/session.rs::a_session_comes_back_through_text`, `restoring_replaces_what_was_there_and_keeps_only_what_a_session_holds`, `a_restored_session_is_the_session` (R4, R7, R17)
- `core/tests/session.rs::saving_goes_through_the_file_system_and_clears_the_dirty_flag` (R5, R17)
- `core/tests/session.rs::a_file_that_is_gone_is_left_out_and_said`, `a_workspace_whose_buffers_are_all_gone_gets_a_scratch_buffer`, `a_missing_unreadable_or_newer_session_file_starts_fresh`, `unknown_fields_are_passed_over_and_missing_ones_get_defaults`, `a_page_comes_back_by_its_url_and_is_fetched_when_first_shown`, `with_a_web_host_a_restored_page_is_opened_in_a_web_view` (R7, R8, R10 to R15, R33, §5.1)
- `core/tests/data_safety.rs::a_buffer_whose_restore_panics_is_skipped_said_and_kept_in_the_session`, `a_file_on_a_volume_not_mounted_stays_in_the_session_and_a_deleted_one_goes`, `a_session_that_cannot_be_understood_is_moved_aside`, `the_session_bookmarks_and_grants_are_kept_as_backups`, `saving_is_paused_until_the_owner_says_to_go_on`, `undo_histories_are_not_written_while_saving_is_paused` (R8, R13, R18, R21, R22, R35)
- `core/src/fs.rs::tests::a_broken_file_is_moved_aside`, `kept_files_have_three_backups_made_once_a_run_an_hour_or_when_they_shrink`, `backups_are_due_on_the_first_write_hourly_and_when_a_file_shrinks` (R13, R18)
- `shell/src/session.rs::tests::the_session_is_saved_when_idle_and_on_quit_and_restored_at_the_next_start`, `saves_that_pile_up_are_written_once_and_the_last_one_wins`, `an_unreadable_session_is_moved_aside_and_not_saved_over`, `a_session_from_a_newer_version_is_never_written_over`, `the_file_saved_over_is_backed_up`, `after_a_caught_panic_the_session_is_not_saved_over`, `safe_mode_leaves_the_session_file_until_it_is_restored` (R5, R11 to R16, R18, R19, R22, R24)
- `shell/src/startup.rs::tests::a_start_that_finishes_leaves_no_marker`, `starts_that_do_not_finish_are_counted_and_say_where_they_stopped`, `safe_mode_comes_from_the_last_start_the_flag_or_option` (R23, R24, R35; tagged only with `shell/app` rules today)
- `core/src/picks.rs::tests::the_file_reads_back_what_was_written`, `the_most_recent_come_first_however_often_the_others_were_picked`, `old_picks_are_forgotten`, `a_list_keeps_at_most_its_share`; `core/src/history/mod.rs::tests::the_file_reads_back_what_was_written`, `a_newer_file_or_another_file_is_not_read`, `titles_lose_their_control_characters` (R25, R26, R33, §5.2, §5.3)
- `core/src/grants.rs::tests::file_grants_cover_what_is_below_and_the_file_round_trips`; `core/src/input_method/table.rs::tests::the_cache_round_trips_and_knows_its_source` (R28, R29)

## 10. Divergences

- **D1** Resolved: R7 now says what the code does (a free restored workspace), and a frame
  with none free is dropped (spec/core/windows.md#R69), so frames are bounded by workspaces.
- **D2.** Resolved (security round 2): edom's own files of §5 are written with
  `FileAccess::write_private_here`, which resolves the directory and not the name, so the
  rename replaces a link planted at the name. Files the owner names (exports, a personal
  dictionary) are still written through a link, as Emacs does.
- **D3** Resolved (leftovers): `RealFs::copy_file` makes the backup's name with
  `O_CREAT | O_EXCL` and copies into the descriptor it opened, so a link made at the name
  at any time is refused, never followed; `core/src/fs.rs::tests::a_copy_never_writes_through_a_link_at_its_name`
  (the race itself is not shown by a test: the open is the only look). Since 2026-11-22 the
  copy goes through a temporary file linked in at the name (D11, below), which keeps this.
- **D4** Resolved: `fs::free_name` appends `-2`, `-3`, ... to a `.broken-` or `.unsaved-` name
  that is taken, and `prune_unsaved` orders by both numbers.
- **D5.** Resolved (security round 2): `Marker::begin` reads with the core's bounded read,
  which opens without waiting; anything else at the name is `init 1`.
- **D6** Resolved: `SavedSession::from_text` cleans names (`restored_name`).
- **D7** Resolved: `open_window` brings a saved rectangle onto a screen (`onto_screen`), and
  at most 32 frames are restored, the rest noted.
- **D8** Resolved: the writer catches a panic of one save (`catch_unwind`) and goes on.
- **D9** Resolved: the shell's `write_atomic` and `Editor::save_session` create a missing
  directory 0700 (`FileSystem::create_private_dir_all`), as the auto-save writer does.
- **D3, D10 and D11: resolved on 2026-11-22 (branch `data-and-packages`).** D10 (R56):
  `restored_name` drops `hides_text` characters as `shown_name` does. D3 and D11 (R40,
  R57): `RealFs::copy_file` writes a new temporary file beside the target
  (`O_CREAT|O_EXCL`), flushes it and links it in with `hard_link`, which neither replaces
  nor follows what is at the name. The texts as found:
- **D10. Restored names keep format characters (R56).** `restored_name`
  (`core/src/session.rs:438-443`) makes `char::is_control` characters spaces and cuts to 300;
  U+202E and the zero widths are `Cf`, not `Cc`, and pass. (The names are made uncleaned in the
  first place by `spec/core/files.md` D10.)
- **D11. A backup is copied in place, unflushed (R57).** `RealFs::copy_file`
  (`core/src/fs.rs:775-783`) is `std::fs::copy` to the final name `.bak.1` with no flush;
  `keep_backups` (`core/src/fs.rs:618-648`) has already moved the last whole `.bak.1` to
  `.bak.2`. The trait's default (`core/src/fs.rs:193-197`) also writes the final name
  directly.
- **D10, D11: checked against the code on 2026-11-22 (third pass).** `restored_name`
  (`core/src/session.rs:439-445`) filters what `shown_name` filters
  (`core/src/unicode.rs:228-240`) by its own copy of the code, so R56's "same function" is
  met in effect; a name that cleans to nothing comes back empty, where `cleaned_name` makes
  it `?` (`core/src/files.rs:204-211`). `RealFs::copy_file` writes, flushes and links
  (`core/src/fs.rs:951-989`), but see `spec/core/files.md` D26 for volumes without links.
- **D12. Wall time picks the `.unsaved-` file that goes (R62).** Resolved (fourth round): `prune_unsaved` never removes the file this quit wrote and orders the others by modification time, then stamp; `keep_backups` takes a `.bak.1` stamped later than now as due. As found: `unsaved_path` names the file
  by `SystemTime::now()` seconds, 0 before the epoch (`shell/src/session.rs:96-104`), and
  `prune_unsaved` sorts by those seconds and removes all but the 3 largest
  (`shell/src/session.rs:108-133`), so with 3 files written while the clock was ahead the
  one this quit wrote is removed. `keep_backups` measures `.bak.1`'s age with
  `now_ns().saturating_sub(at)` (`core/src/fs.rs:797-798`), 0 for a file stamped in the
  future, so no hourly backup is due. Found by reading.
- **D13. Placeholders are written back empty (R63).** A placeholder is written as `(unknown)`
  (`core/src/session.rs:545`), its content gone, and restoring it is `a kind this build does
  not know` and not kept (`core/src/session.rs:1314`): after one run of an older build the
  newer build's buffers are gone from the session.
- **D14. Two runs may save one session file (R64).** The lock is taken only at the lock
  path (`shell/src/instance.rs:1-19`): runs with their own `--session-file` take none, so two
  such runs naming one file, or a run under `$EDOM_INSTANCE_LOCK` beside the owner's run,
  save over each other's sessions, the last quit winning; the writer
  (`shell/src/session.rs:136-160`) takes no lock of its own. Found by reading.

### Tenth pass (2026-11-24)

- **D15. A page's userinfo is written to the session file (R65, R60; medium, a password
  on disk).** `session_url` (`core/src/session.rs:1866-1875`) clears the query and the
  fragment and nothing else, and `saved_content` keeps a page as
  `SavedContent::Page(session_url(page.url()))` (`core/src/session.rs:1038`). The user name
  and password of `https://user:pw@host/` stay, and are written at every save to the
  session file and its backups. Everything else already drops them: `shown_url`
  (`core/src/web.rs:2993-3004`) for names and messages, the history's `history_url`
  (`core/src/history/mod.rs:1033-1034`); the buffer's saved name is the shown one
  (`saved_name`, `core/src/session.rs:1012-1018`), so only the `page` entry carries it.
  Found by reading.

### Round 10 (2026-11-25)

- **D15** Resolved: `session_url` drops the user name and password, and before each save
  the session file and its backups written earlier are scrubbed of them
  (`scrub_kept_sessions`, by the editor's saver and the app's writer). `.unsaved-` copies
  written before are not scrubbed. Tested by R65's test.
