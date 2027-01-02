# Files

## 1. Scope

This part owns how a buffer visits a file: reading it into a buffer, the visit's record (path,
resolved path, line ending, whether it is on disk), buffer names taken from files, saving
(on the caller's thread or by the save writer), the modified flag as it relates to the file,
the two questions about a file changed by someone else (before an edit and before a save),
auto-revert (the watcher, its interval, stamps and hashes, deleted files, directory buffers),
auto-save and recovery, moving, copying and deleting the current file, the quit's question
about what would be lost, and the file-system trait every file access goes through
(`FileSystem`, `FileAccess`, `RealFs`, `MemFs`), with its atomic write and its read that cannot
block.

It does not own: the text model and positions (`spec/core/text.md`); transactions, undo and
the per-file undo history's format (`spec/core/transactions.md`; this file says only when the
history is written and read); the session file, the trust file, backups `.bak.N` and the
`.broken-` files (`spec/core/session.md`); dired, the language servers, version control and
helia (their packages); PDF buffers (`core/src/pdf/`); files reached by Lisp packages, which
go through Racket's security guard, not the core (decision SEC-0070).

## 2. Terms

- **Visit**: the editor's record that a buffer stands for a file: `path` (absolute, `.` and `..`
  resolved lexically, as the user named it), `canonical` (`path` with symbolic links resolved;
  for a file that does not exist, its directory resolved and the name appended), the **line
  ending** (`Lf` or `Crlf`) and **on disk** (the file existed when visited or has been written
  since).
- **Visiting buffer**: a buffer with a visit.
- **Modified**: the buffer's content state differs from its saved state
  (`spec/core/transactions.md` R10).
- **Stamp**: what a file was at one moment: modification time in nanoseconds since the Unix
  epoch (`Metadata::modified_ns`, possibly none), length in bytes, the content hash of its bytes
  when it has at most 1 MiB, and whether it is **racy** (taken less than 2 s, `RACY_NS`, after the
  file's modification time by the file system's clock, or the time is unknown).
- **Content hash**: `content_hash`, a 64-bit FxHash-style hash: start from the byte length; for
  each 8-byte little-endian word, then each remaining byte, `hash = (rotl(hash, 5) ^ x) *
  0x517cc1b727220a95` (wrapping). Not cryptographic.
- **Visited stamp** / **seen stamp**: per watched buffer, the file as the buffer's text is based
  on it, and as the watcher last saw it.
- **Disk state**: `InStep`, `Changed` or `Deleted` (`DiskState`).
- **Watcher**: the thread `edom-auto-revert`.
- **Save writer**: the thread `edom-save`; **history writer**: `edom-undo-history`
  (`spec/core/transactions.md` R40); **auto-save writer**: `edom-auto-save`.
- **Data directory**: `Editor::user_data_dir()`; the application's is
  `~/Library/Application Support/edom`. None in tests and scripted runs.
- **File-system clock**: `FileSystem::now_ns`, the system's wall clock in nanoseconds unless the
  file system says otherwise (`MemFs` has its own, which tests advance and freeze).

## 3. Interface

### Commands

| Command | Effect | Keys by default | Contract |
|---|---|---|---|
| `find-file` | external | `C-x C-f` (`global`), `SPC .` (`leader`) | With a string argument visit it; else ask `Find file: ` at a path prompt. A directory opens a directory buffer. |
| `save-buffer` | external | `C-x C-s`, `SPC f s` | Save the current buffer (R14–R20), in the background where there is a save writer; a buffer with no file asks for one as `write-file` does. |
| `write-file` | external | `C-x C-w`, `SPC f S` | Write to a named file and visit it (R21). |
| `revert-buffer` | external | `SPC b r` | Replace the text with the file's (R23). |
| `kill-buffer` | local | `C-x k` | Read a buffer name (default the current) and kill it, asking first for a modified visiting buffer (R27). |
| `kill-current-buffer` | local | `SPC b d`, `SPC b k` | The same for the current buffer. |
| `kill-buffer-discard-changes` | external | none | Remove a buffer (the current, or the id given) without asking. |
| `save-buffers-kill-terminal` | external | `C-x C-c`, `SPC q q` | Quit, asking first what would be lost (R28). |
| `restart-edom`, `save-buffers-restart-edom` | external | none | Restart, asking as the quit does / after saving every modified file buffer. |
| `copy-buffer-file-path` | local | `SPC f y` | Put the file's path (or the buffer's directory) on the kill ring. |
| `copy-file-to-clipboard` | local | `SPC f Y` | Put the buffer's file on the system clipboard as a file (`spec/input/emacs-editing.md` R98). |
| `move-this-file`, `copy-this-file`, `delete-this-file` | external | `SPC f R`, `SPC f C`, `SPC f D` | R29–R31. |
| `auto-revert-mode` | (mode) | none | Buffer-local mode, lighter ` ARev`. |
| `global-auto-revert-mode` | (mode) | none | Global mode, on by default. |
| `do-auto-save` | external | none | Auto-save now; says `No buffer needed auto-saving`, `Auto-saved 1 buffer` or `Auto-saved N buffers`. |
| `recover-file` | reversible | none | With a string argument, ask `Recover auto-save data of P? (yes or no) `; without, ask `Recover file: ` with the recoverable files as candidates. |
| `recover-this-file` | reversible | none | The same for the current buffer's file; `This buffer visits no file` without one. |
| `recover-session` | reversible | none | Ask `Recover (a file, or all): ` (match required); `No auto-save data is newer than its file` when there is none. |

### Settings

| Setting | Type | Default | Meaning |
|---|---|---|---|
| `global-auto-revert-mode` | boolean | `#t` | The global mode (R33). |
| `auto-revert-interval` | number, seconds | 1 | Watcher period; a number > 0 (an integer, or a string that parses as a decimal); below 0.1 means 0.1; 0, negative or unparsable is refused with `auto-revert-interval is a number of seconds above 0`. |
| `global-auto-revert-non-file-buffers` | boolean | `#f` | Directory buffers are watched too (R40). |
| `auto-save-default` | boolean | `#t` | `#f` or `()` turns auto-save off. |
| `auto-save-interval` | integer, keys | 300 | Auto-save after this many inputs; ≤ 0 means never by count; anything not an integer is refused (R51). |
| `auto-save-timeout` | number, seconds | 30 | Auto-save after this long without input; an integer or a decimal string as for `auto-revert-interval`; ≤ 0 means never by time (R51). |

### Hooks and services

- `after-save-hook` (via `packages_after_save`) runs after a save is applied (R18).
- The package service `WatchesFile` (package API version 22): a package that keeps a buffer in
  step itself (helia's synced notes); such a buffer is watched for the package and never
  reverted or asked about (R43, R98).
- The event `file-changed-on-disk-functions` (buffer, text; native packages only, decision
  0196): what the watcher found of a file a package keeps in step (R98).
- Packages may take over a save (`packages_save`) and a revert (`packages_revert`).
- `focus-in-hook` (a frame got the focus) has the watcher look at once.

### Rust API (`edom_core`)

- `Editor::visit_file(path) -> Result<BufferId>`, `Editor::open_file(path)`,
  `Editor::read_file(path) -> Result<String>`.
- `Editor::buffer_file`, `buffer_file_display`, `buffer_line_ending`, `buffer_modified`,
  `find_file_buffer`, `modified_file_buffers`, `default_directory`, `expand_path`,
  `abbreviate_path`.
- `Editor::set_buffer_unsaved_work(id, on)`, `holds_unsaved_work(id)`,
  `unsaved_work_buffers()` (R83).
- `Editor::save_buffer(id)`, `save_buffer_unasked(id)` (R82), `save_buffer_in_background(id)`, `write_visited(id)`,
  `write_visited_in_background(id)`, `write_file(id, path)`, `revert_buffer(id)`,
  `after_save(id)`, `save_all_file_buffers() -> Vec<String>`, `files_moved(from, to)`.
- `Editor::set_save_writer(bool)`, `save_writing(id)`, `saves_wait()`.
- `Editor::max_file_size()`, `set_max_file_size(bytes)` (default `DEFAULT_MAX_FILE_SIZE`,
  8 MiB).
- `Editor::global_auto_revert_mode`, `set_global_auto_revert_mode`, `auto_revert_mode`,
  `set_auto_revert_mode`, `auto_revert_interval`, `auto_reverts`, `buffer_disk_state`,
  `auto_revert_check_now`.
- `Editor::auto_save_dir`, `auto_save_note_input(Instant)`, `auto_save_deadline`,
  `auto_save_tick(Instant)`, `do_auto_save`, `auto_save_check`, `auto_save_recoverable`,
  `recover_file`; `auto_save_name(dir, file)`, `auto_saved_file(name)`.
- `Editor::set_file_system(Arc<dyn FileSystem>)`; the trait `FileSystem`; `FileAccess`;
  `RealFs`; `MemFs` (in-memory, with permission bits, a clock, and injectable failures
  `MemOp`); `FsError { kind: FsErrorKind, message }`, `Metadata`, `FileKind`, `DirEntry`,
  `normalize(path)`.
- `edom_api` re-exports what packages need (`packages/api/src/ed/file.rs`).

## 4. Behaviour

### Visiting

- **R1.** A path given to the API is made absolute against the file system's working directory
  (or `/` if it has none) and normalized lexically (`.` dropped, `..` pops a normal component,
  `..` at the root stays). A path typed at a prompt is expanded by `expand_path`: whatever
  precedes the last `//` is dropped, then whatever precedes the last `/~/`; a leading `~` alone
  or `~/` is the home directory; a relative path is relative to the buffer's default directory.
- **R2.** A file MUST be visited by at most one buffer: visiting a path whose canonical path is
  that of an existing visit MUST return that buffer (the one with the lowest id) and read
  nothing. `open_file` MUST then make that buffer current, switching workspace if it is in
  another; `find-file` says `NAME is open in workspace W` when it switched.
- **R3.** Visiting a path that does not exist MUST create an empty, unmodified buffer with
  `on_disk` false and line ending `Lf`; `find-file` says `(New file)`.
- **R4.** Visiting an existing path MUST refuse, creating no buffer, with `file-error`:
  a directory (`P is a directory`; `open_file` and `find-file` open a directory buffer
  instead); anything not a regular file (`P is not a regular file`); a file longer than the
  size limit (`P is X.Y MiB and exceeds the limit of Z.W MiB for opening a file`, sizes in MiB
  to one decimal; without the size when the file grew past the limit while read); a file that is
  not valid UTF-8 (`P is not valid UTF-8 (first bad byte at offset N)`, N in bytes); any other
  read failure, with the file system's message. P is abbreviated with `~`.
- **R5.** The text read MUST be the file's bytes decoded as UTF-8 without loss (a BOM is the
  character U+FEFF). If the file has at least one line feed and every line feed is preceded by a
  carriage return, the line ending is `Crlf` and each `\r\n` becomes `\n`; otherwise it is `Lf`
  and the text is kept as it is. The final newline is neither added nor removed.
- **R6.** Loading is not a transaction: the buffer is created holding the text, so undo cannot
  go back before it. After a load the buffer MUST be unmodified, its stamp recorded (R32), its
  language and text modes set from the path, packages told (`packages_file_visited`), and its
  saved undo history read (`spec/core/transactions.md` R41).
- **R7.** A path ending in `.pdf`, or in the extension of an image (`spec/web/pdf.md` R129),
  that exists is shown by a PDF buffer, which visits no file.
- **R8.** A visiting buffer MUST be named after its file's last component; when several visiting
  buffers have one name, or a buffer without a file has it, each MUST be named
  `name<dir>`, with as many trailing directories as it takes to tell all of them apart, all at the
  same depth (`name</>` for a file at the root). Names MUST be recomputed whenever a buffer
  starts or stops visiting a file or is removed.
- **R9.** `default_directory(buffer)` MUST be, in order: the directory a directory buffer shows;
  one set by `:cd` for the buffer; the directory of its file, or of
  the PDF or image it shows (not a download's); a terminal's; a package's; the process's working directory unless it is `/`; the home directory; `/`.
- **R10.** `read_file(path)` MUST read as a visit does (size limit, UTF-8, CRLF made LF) without
  making a buffer.

### The file-system trait

- **R11.** Every file operation of the core MUST go through `FileAccess`, which calls
  `FileAccess::check(access, path)` (stat, read, list or write) before the `FileSystem` call.
  `check` MUST currently allow everything (FILES-0004).
- **R12.** `RealFs::read(path, max)` MUST open with `O_NONBLOCK | O_CLOEXEC | O_NOCTTY`, look at
  what it opened, refuse a directory (`IsADirectory`) and anything not a regular file
  (`NotAFile`) without reading, refuse a file longer than `max` bytes (`TooLarge`), and read at
  most `max + 1` bytes, refusing with `TooLarge` if more came. A FIFO MUST be refused without
  blocking.
- **R13.** `FileAccess::write_atomic(path, bytes)` MUST: resolve links in `path` (writing the
  file a link points to, keeping the link); create a new file
  `.NAME.edom-PID-N.tmp` in the target's directory exclusively (N from a process-wide counter;
  up to 16 names tried, skipping ones that exist; else fail `AlreadyExists`, `Cannot create a
  temporary file in DIR`), with the target's permission bits (or mode 0600 for
  `write_private`; a new file without a mode gets the platform default), and flush it to stable
  storage (`sync_all`, `F_FULLFSYNC` on macOS); rename it over the target; flush the directory.
  If writing or renaming fails, the temporary file MUST be removed and the target left as it
  was. A directory that cannot be flushed MUST NOT fail the write. Owner, group, extended
  attributes, ACLs and hard links are not kept.
- **R13a.** An `EPERM` from the system MUST be reported as `PermissionDenied` with the message
  `macOS does not let edom read P: allow edom under System Settings > Privacy & Security > Files
  and Folders`.

### Saving

- **R14.** `save_buffer` of a buffer that visits no file MUST fail with `no-file`, `Buffer NAME
  is not visiting a file`; `save-buffer` instead asks for a file as `write-file` does. A buffer
  that shows a rendered page MUST be refused with `file-error`, `Buffer NAME shows a rendered
  page; its text is not a file's`.
- **R15.** A buffer that is unmodified and on disk MUST NOT be written; the echo area says
  `(No changes need to be saved)`. An unmodified buffer whose file is not on disk (new, or
  deleted) MUST be written.
- **R16.** Before writing over a file that is on disk, unless a save of the same buffer is being
  written by the save writer, the save MUST look at the file (R39); if it changed since the
  buffer read or saved it, the save MUST ask `NAME has changed since visited or saved. Save
  anyway? (yes or no) ` and write only after `yes`. This holds whether or not auto-revert is on
  and whether or not the watcher saw the change; a `y` to the edit question (R37) does not
  answer it.
- **R17.** A file that is not a regular file MUST be refused (`P is not a regular file`), and a
  file none of whose write bits (0o222) are set MUST be refused (`P is write-protected`), before
  anything is written.
- **R18.** A save on the caller's thread MUST first wait for every save the save writer was
  handed, then write the buffer's text atomically (R13), in UTF-8 with the visit's line ending
  (`Crlf` puts `\r` before every `\n`); then: mark the buffer saved (saved state = content
  state), set `on_disk`, re-resolve `canonical`, remove its auto-save files (R46), restamp the
  file from its metadata and the written bytes' hash, say `Wrote P: L lines, B bytes` (L counts
  a last line without a line feed; B in bytes), write the undo history, and run the packages'
  after-save work.
- **R19.** With a save writer (`set_save_writer(true)`; the application turns it on in a run
  with a session), `save-buffer` and `:w` MUST do R14–R17 on the editor's thread, then hand the
  buffer's rope (shared, not copied), path, line ending and content state to the save writer and
  say `Saving file P...`. Saves MUST be written in the order handed over. When a save's report is
  applied (in `poll_background`, or by `saves_wait`): if the buffer still visits that path, its
  saved state MUST become the content state handed over (so it stays modified if edited
  meanwhile), and R18's remaining steps follow, except that the undo history MUST be written
  only if the buffer's content state is still the one written. If the buffer was killed or
  visits another file, only `Wrote ...` is said. A failed write MUST leave the buffer modified,
  say `Saving P failed: WHY`, and have the watcher look soon.
- **R20.** While a save of a buffer is being written, the watcher's findings about its file MUST
  be dropped, and a second save of it MUST NOT ask R16's question. Writes on the editor's thread
  (`write-file`, `:w FILE`, `save_buffer`, the restart's save-all) and the quit's question MUST
  wait for the saves handed over first. If the writer thread is gone, the save MUST be written
  on the caller's thread.
- **R21.** `write_file(id, path)` MUST refuse the minibuffer (`The minibuffer cannot visit a
  file`), a path without a file name (`P is a directory`) and a file another buffer visits
  (`Buffer OTHER is visiting P`); then write as R18 and make the buffer visit `path` (keeping its
  line ending) and rename it. `write-file` MUST ask `File P exists; overwrite? (yes or no) ` before
  replacing an existing file that is not the buffer's own. The undo history MUST be kept under
  the new path (`spec/core/transactions.md` R44 and R35).
- **R22.** `save_all_file_buffers` MUST save each modified visiting buffer without R16's question
  but never over a file that changed since visited (R16's look; `NAME: changed on disk since
  visited; not written over`, spec/shell/app#R99; third round 2026-11-22), each inside a
  panic guard, and return one line `NAME: WHY` per failure (`NAME: an
  internal error (logged)` for a panic).

### Reverting

- **R23.** `revert_buffer(id)` MUST: let a package answer first; reload a page buffer; refuse a
  rendered buffer and a buffer with no file; read the file as R4–R5 (on failure the buffer is
  left as it was); then replace the text, as one transaction of source `disk`, by deleting the
  part between the longest common prefix and the longest common suffix (in characters, the
  suffix not overlapping the prefix) and inserting the new middle. Equal texts MUST log nothing.
  It says `Reverted buffer from P`.
- **R24.** Through a revert, point, the marks and every window's point and start of that buffer
  MUST map as: a place at or before the prefix stays; a place at or after the old end of the
  changed part moves by the change in length; a place inside it keeps its line (0-based) and
  column (in characters), the column clamped to the new line's length without its newline, and
  goes to the end of the text if the line is gone.
- **R25.** After a revert the buffer MUST be unmodified, its line ending re-detected, `on_disk`
  set, its file restamped, this run's auto-save file removed (R46), and, if the text changed,
  its undo history written.

### Killing and quitting

- **R26.** Removing a buffer MUST end its visit, stop watching it, remove this run's auto-save
  file of it, and recompute names (`spec/core/tree.md` and `spec/core/transactions.md` R25
  for the rest).
- **R27.** `kill-buffer` and `kill-current-buffer` MUST remove a buffer at once unless it visits a
  file and is modified; then they MUST ask `Buffer NAME modified; kill anyway? (yes or no) `, and
  `yes` runs `kill-buffer-discard-changes` with its id. A terminal whose program lives in the
  daemon asks its own question first.
- **R28.** `save-buffers-kill-terminal` and `restart-edom` MUST wait for the saves being written,
  then, if anything would be lost, ask one question `LOSSES; quit anyway? (yes or no) ` (or
  `restart`), LOSSES joined by `, and ` from: `1 buffer has unsaved changes` / `N buffers have
  unsaved changes`; `NAME is over 256 KiB and comes back empty` / `A, B are over 256 KiB each and
  come back empty` (buffers without a file whose text the session cannot keep,
  `spec/core/session.md`). With nothing to lose they act at once.

### Moving, copying and deleting the current file

- **R29.** The three commands MUST refuse a buffer with no file or whose file is not on disk
  with `no-file`, `Buffer is not visiting any file`, before asking anything. With a string
  argument they use it; else they ask `Move file to: ` / `Copy file to: ` at a path prompt
  starting in the buffer's directory. An empty answer is `Empty file name`. A destination that
  is a directory, or ends in `/`, keeps the file's name. Missing directories MUST be made. The
  file itself is refused (`P is the file itself`), and so is a file another buffer visits; a
  destination that is not a regular file is refused (`P is not a regular file`); an existing
  file is replaced only after `File P already exists; rename to it anyway? (yes or no) ` (or
  `copy to it anyway?`).
- **R30.** Moving MUST rename the file on disk as it is (unsaved changes stay in the buffer, still
  modified) and then `files_moved(from, to)`: every visit at or below `from` MUST take the new
  path, recent files follow, the watcher's list is refreshed (stamps kept), each moved buffer's
  undo history is moved and (if unmodified) written again, its language reset, and packages
  told; directory buffers are listed again. It says `File moved to "P"`. Copying MUST copy the
  file on disk (not the buffer) and visit the copy: `File copied to "P"`.
- **R31.** `delete-this-file` MUST ask `Really delete "P"? (yes or no) `, or `Really delete "P"
  and discard its unsaved changes? (yes or no) ` when the buffer is modified; after `yes` the file,
  its buffers (without a second question), its saved undo history and its recent-files entry go,
  and it says `Deleted "P"`. A missing file is `File doesn't exist: P`, a directory `P is a
  directory`. There is no trash.

### Auto-revert

- **R32.** When a buffer's text is read from its file or written to it, the editor MUST record
  the file's stamp as both its visited and seen stamps (none for a file not there), set its disk
  state `InStep`, clear its acceptance and unreadable marks, and start a new edition of its
  stamp, so a watcher finding about an older edition is dropped.
- **R33.** A buffer MUST be watched when: (`auto-revert-mode` is on in it or
  `global-auto-revert-mode` is on) and it does not show a rendered page and no package watches
  its file (`WatchesFile`) and it visits a file — or, with `auto-revert-mode` in it or
  `global-auto-revert-non-file-buffers`, it shows a directory. A buffer that visits a file a
  package watches MUST be watched whatever the modes, for that package (R98).
- **R34.** The watcher MUST start once something is watched and the front end has given a waker,
  and then, every `auto-revert-interval` (by the monotonic clock of the condition-variable wait),
  or at once when asked (a frame focused, a failed save, R38), look at each watched file: stat
  it; a file not found that was seen MUST be reported `Gone`; one that cannot be stat'ed for
  another reason, or is not a regular file now, reports nothing; one with no seen stamp (it came
  back) MUST be read and reported `Changed`; one whose stat (time in ns and length) equals the
  seen stamp's reports nothing unless that stamp is racy, in which case a file of at most 1 MiB
  with a hash MUST be read and reported `Changed` if its hash differs, and the stamp reported
  settled (not racy) once the file's time is at least 2 s old; one whose stat differs MUST be
  read (at most the size limit) and reported `Quiet` if its hash and length equal the seen
  stamp's, else `Changed`. The watcher MUST wake the editor after a look that found something.
- **R35.** A `Quiet` finding MUST replace the seen stamp, and the visited stamp too when they
  were equal; nothing else changes.
- **R36.** A `Changed` finding MUST set `on_disk`. If the new stamp has the same content as the
  visited one (equal hashes and lengths where both have hashes, else equal times and lengths),
  the buffer is in step again (no revert). Otherwise the disk state MUST become `Changed`; an
  unmodified buffer MUST then be reverted to the bytes read (R23–R25, source `disk`, the echo
  area `Reverted buffer NAME`, nothing said if the text was equal); bytes that cannot be decoded
  or were not read MUST leave the buffer, mark it unreadable (not tried again until the file
  changes again) and say `NAME changed on disk and was not read again: WHY`. A modified buffer is
  left as it is and its mode line shows `changed on disk` (face `mode-line-warning`, a click
  runs `revert-buffer`).
- **R37.** While a buffer's disk state is `Changed`, not accepted, and no package watches it, the
  outermost command run in it whose effect class is `reversible` MUST be held back and the echo
  area say `NAME changed on disk; really edit the buffer? (y, n, r) `; the next key answers:
  `y` marks the change accepted and runs the held command; `n` says `File changed on disk`;
  `r` runs `revert-buffer`; `C-g` says `Quit`; any other key says `Please type y, n or r. ` and
  the question again, and waits again. Commands of other classes are never held (a `local`
  command that edits is not held; a `reversible` one that edits nothing is).
- **R38.** A buffer whose disk state is `Changed`, that is not unreadable, and that has become
  unmodified (its changes undone) MUST be reverted to what the file holds: at the next poll the
  watcher is asked to read it at once and the revert follows its report (`auto_revert_check_now`
  reads it on the caller's thread instead).
- **R39.** The save's own look (R16) MUST say "changed" when: a package does not watch the
  buffer; there is a visited stamp; the file exists and is a regular file; and either its stat
  differs from the visited stamp's (and, for a file of at most 1 MiB with a visited hash, its
  bytes hash differently, or cannot be read), or the stamp is racy and its bytes hash
  differently.
- **R40.** A directory buffer that is watched MUST be listed again (`revert-buffer`) when its
  directory's stat (time and length) changes.
- **R41.** A `Gone` finding MUST set the disk state `Deleted`, clear `on_disk`, and leave the
  text; the mode line shows `deleted` (face `mode-line-error`, a click runs `save-buffer`), edits
  are not asked about, and the next save writes the file even if unmodified (R15).
- **R42.** A finding MUST be dropped if its edition is not the buffer's current one, the buffer
  is no longer watched, or a save of it is being written (R20).
- **R43.** A buffer a package watches (`WatchesFile`) MUST NOT be reverted, held (R37) or asked
  about at save (R39); its file is watched for the package (R98). After a package's own write (`after_save`), the file MUST be restamped
  unless its stat already equals the visited stamp.

### Auto-save

- **R44.** Auto-save MUST be on only when `auto-save-default` is neither `#f` nor `()` and the
  run has a data directory; the directory is `DATA/auto-save`. Each key or click MUST count one
  input and set the time of the last input (`auto_save_note_input`, the monotonic clock). The
  deadline is: none without input since the last auto-save, or when off; the last input's time
  when at least `auto-save-interval` inputs were counted; else the last input plus
  `auto-save-timeout`. `auto_save_tick(now)` at or after the deadline MUST reset the count and
  run `do_auto_save`.
- **R45.** `do_auto_save` MUST hand to the auto-save writer, for each modified visiting buffer
  whose content state differs from the one it was last auto-saved at, its rope and the file
  `DATA/auto-save/#FLAT#`, where FLAT is the visited path with each `/` made `!`, and each `!`,
  `%`, control character and byte that is not UTF-8 written `%XX` (two upper-case hex digits
  per byte; Emacs doubles `!`, which is not one-to-one, R58). The writer MUST write, of what
  piled up, only the newest text of each file, in the order the files first came, with
  `write_private` (mode 0600, atomic), the text as the buffer holds it (UTF-8, LF line
  endings), creating the directory first; a failure is written to standard error and said as
  R59 says. Auto-save MUST go on while saving is paused (SHELL-0002). A buffer whose
  file is a secret (`Editor::undo_history_denied`, `spec/core/transactions.md` R34) MUST NOT
  be auto-saved (SEC-0115).
- **R46.** Saving a buffer (R18, R19, `write-file`) MUST remove its auto-save file, this run's or
  an earlier run's. Reverting or killing it MUST remove the file only if this run auto-saved it.
- **R47.** `auto_save_check` (the application calls it after restoring the session) MUST list at
  most 10,000 entries of the auto-save directory, take each name that decodes back to an absolute
  path, keep those whose auto-save file's modification time is later than the file's or whose
  file is gone, sort them, remember them as recoverable, and, if any, append to the echo area
  `Auto-save data is newer than P: M-x recover-session (or recover-file) brings it back` (`N
  files` for several), after `; ` if there was a message.
- **R48.** `recover_file(P)` MUST read the auto-save file (at most 256 MiB, UTF-8; else `No
  auto-save data for P` / `The auto-save data is not UTF-8`), open P, and replace its whole text
  with it as one batch of source `native`, so that undo takes it back and the buffer is modified;
  P stops being recoverable; it says `Recovered P from its auto-save data; save it to keep it`.
  Without a data directory it fails with `This run keeps no auto-save files`. `recover-session`
  with `all` recovers each and says `Recovered N files; save them to keep them`, or the failures
  joined by `; `.

### Trust

- **R49.** Visiting, saving, reverting, auto-revert and auto-save MUST NOT consult workspace
  trust: they read and write the owner's files and run no code from them. What a visit starts
  that does run a directory's code (a language server, direnv, version control, Agda, helia)
  asks for trust itself (`docs/design/decisions/security.md`, SEC-0001 to SEC-0005).

### Settled since

- **R50.** R37's question MUST hold only a command the owner runs (a key, a click, `M-x`, a
  prompt's action). A command that a Lisp command or a hook's function runs through
  `run-command` (`Editor::run_command_for_invoke` and its variants) MUST run without the
  question even at depth 0, as part of the command that asked (FILES-0016: "commands run by
  other commands or by Lisp are not held").
- **R51.** `auto-save-interval` MUST be an integer setting (a count of keys, as in Emacs): a
  decimal or other value is refused when set, never read silently as 300. `auto-save-timeout`
  MUST read as `auto-revert-interval` does: an integer, or a string that parses as a decimal
  number of seconds (`"0.5"`); ≤ 0 turns the idle auto-save off (FILES-0021).
- **R52.** When an unmodified buffer's file has grown past the size limit, so the watcher could
  not read it, the message MUST be `NAME changed on disk and was not read again: it is X.Y MiB
  and exceeds the limit of Z.W MiB for opening a file` (R4's sizes); `too large or unreadable`
  is left for a file that could not be read for another reason.
- **R53.** `write-file`, `:w FILE`, the programmatic `save_buffer` (packages, Agda, the edit
  server) and save-all at a restart MUST write and flush on the caller's thread, after the
  saves being written off the thread (FILES-0020); only `save-buffer`, `:w` and `:wall` in a
  run with a session use the save writer (R19).
- **R54.** The racy window (R34) MUST be judged by the file system's clock (`FileAccess::now_ns`)
  against the file's modification time; a modification time in the future counts as racy. A
  file system whose times come from a clock more than 2 s behind this machine's makes a stamp
  settle early, and a same-length change within one tick of its stat can then be missed; this
  is accepted (FILES-0022).

### Hardening (2026-11-21)

Bounds:

- **R55.** Every read of a file the core makes MUST name its limit: a visit, `read_file`, a
  revert and the watcher's read `max_file_size()` (default 8 MiB; `set_max_file_size` takes
  any `u64`); the save's look and the racy re-read 1 MiB; recovery 256 MiB; the auto-save
  directory listing and path completion 10,000 entries. Past a limit the read fails
  (`TooLarge`, R4's message) and changes nothing; no read is unbounded.
- **R56.** Sizes and offsets in messages are in bytes (R4's offset of the first bad byte, B in
  `Wrote P: L lines, B bytes`) or MiB to one decimal; L counts line feeds plus one for a last
  line without one, in `u64`.
- **R57.** An auto-save file's name is `#FLAT#` (R45). A name longer than the file system
  allows (255 bytes on APFS) MUST NOT fail silently: the buffer is auto-saved under
  `#H#`, H the 16 hex digits of R33's FNV-1a hash (`spec/core/transactions.md`) of the path,
  with the path itself on the file's first line, as Emacs's `auto-save-file-name-transforms`
  hashes long names; recovery reads that line.
- **R58.** Two different paths MUST NOT share an auto-save file. FLAT as R45 defines it is
  not one-to-one (`/a!/b` and `/a/!b` both give `#!a!!!b#`), so the encoding MUST escape so
  that decoding is unique, or recovery MUST check the path recorded in the file (R57) and pass
  over a file whose recorded path is not the one decoded.

Errors and their resulting state:

- **R59.** A failed auto-save write MUST be said in the echo area once per buffer and failure
  kind (`Auto-saving NAME...error: WHY`, as Emacs says), as well as on standard error; the
  buffer's last-auto-saved state is not advanced, so the next auto-save tries again.
- **R60.** A save that cannot create its temporary file in the target's directory (a
  directory the owner cannot write, though the file is writable) MUST fail with that error and
  leave the file as it was; edom does not fall back to writing the file in place.
- **R61.** A save whose rename succeeded but whose directory flush failed is a success
  (R13); a save whose `sync_all` failed MUST fail and remove its temporary file.

Ordering and concurrency:

- **R62.** R16's look and the write are not one atomic step: a change made by another program
  between them is overwritten, without a question (as in Emacs). The window is at most the
  time of one atomic write.
- **R63.** The save writer MUST NOT reorder saves of one path; a save handed over after a
  `write-file` to the same path is written after it (R20).
- **R64.** A crash or kill at any point of an atomic write (R13) leaves the target whole: its
  old bytes or its new bytes, and at most a `.NAME.edom-PID-N.tmp` beside it. A crash between
  the rename and the editor marking the buffer saved leaves the file new and the buffer
  (after a restart) as the session restores it.
- **R65.** A watcher finding about a file is applied on the editor's thread only, in
  `poll_background`; a finding is never applied to a buffer that started visiting another file
  since (R42's edition).

Editor-thread time (invariant 5):

- **R66.** On the editor's thread a visit reads at most the size limit, a save's look at most
  1 MiB, a background save copies nothing (the rope is shared, R19), and a revert's diff is
  linear in the two texts. A read of a regular file on a stalled network volume can still
  block (O_NONBLOCK does not apply to regular files); this is accepted.

Security (threat model: a malicious file or repository; another local process of the same
user; a guarded package; the remote-control client):

- **R67.** A buffer name taken from a file's name MUST be cleaned as names a page or program
  chooses are (`shown_name`, SEC-0101): format characters (bidirectional controls, zero
  widths) removed, control characters (line feeds, escapes) shown as spaces. A repository's
  file named `invoice\u{202E}fdp.exe` or with a line feed in it cannot make the mode line,
  buffer list or `Wrote ...` message say something else. The visit's `path` keeps the real
  name.
- **R68.** Visiting a path that is, or passes through, a link whose target lies outside the
  directory the path names (a repository's `notes.txt` pointing to `~/.zshrc`) MUST say so in
  the echo area at the visit (`P is a link to Q`), since saving writes Q (R13).
- **R69.** A file command run for a guarded principal or remote control (`find-file`,
  `save-buffer`, `write-file`, `revert-buffer`, `evil-write`, `evil-update`, `evil-edit`,
  `evil-ex-read`) MUST be checked against that principal's file grant, with links in the path
  followed, before anything is read or written (`spec/security/principals.md`,
  `core/src/principal.rs` `FILE_COMMANDS`); `FileAccess::check` allows everything (R11), so
  this check is the only one. Every other command that reads or writes a file (`recover-file`,
  `move-this-file`, `copy-this-file`, `delete-this-file`, `do-auto-save`) is not in the set a
  guarded principal may run.
- **R70.** A file's content is data: visiting, reverting and auto-revert run nothing from it
  (R49); a file's local variables line is not obeyed by the core.
- **R71.** Nothing read from the auto-save directory is applied without the owner: `auto_save_check`
  only lists, and recovery replaces a buffer's text only after the owner's `yes`, leaving the
  buffer modified and the file untouched until the owner saves (R48).
- **R72.** A device, FIFO, socket or directory at a visited path (put there by a repository's
  checkout or another process) MUST be refused without blocking at the visit, the revert,
  the watcher's read and the save (R4, R12, R17).

### Hardening, second pass (2026-11-21)

Saves in flight (the save writer against the editor's thread):

- **R73.** Every operation that reads, moves, copies or deletes a visited file, or replaces a
  buffer's text from disk, MUST first wait for the saves handed to the save writer (R20 names
  only the writes): `revert-buffer`, `move-this-file`, `copy-this-file`, `delete-this-file`,
  `recover-file` and `files_moved`'s callers. Otherwise a save handed over just before (a
  Lisp command that runs `save-buffer` and then `move-this-file`, or a keyboard macro) is
  written to the old path after the move, bringing a deleted or moved file back with the new
  text while the moved file keeps the old (D12).
- **R74.** A panic while the save writer writes one save MUST be caught, reported as that
  save's failure (`Saving P failed: an internal error (logged)`, R19's failed write) and the
  writer go on to the next, as the session writer does (`spec/core/session.md` R52). A save
  handed over that the writer never reports (its thread is gone) MUST be said failed at the
  next `poll_background`, the buffer left modified, and the buffer MUST stop counting as being
  saved at once, so that R20's dropping of the watcher's findings does not last (D13).

Names the file system must take:

- **R75.** A file that can be visited MUST be savable: R13's temporary name
  `.NAME.edom-PID-N.tmp` is up to about 25 bytes longer than NAME, so for a NAME longer than
  the file system's limit (255 bytes on APFS) less that, the temporary name MUST be shortened
  (a prefix of NAME cut at a character boundary, then a hash of NAME) rather than fail with
  `File name too long`. Likewise R57's choice between `#FLAT#` and `#H#` MUST count the
  temporary name the auto-save writer makes beside it, not only `#FLAT#` (D14; reopens D7 in
  part).

Auto-save files across moves, deletes and start:

- **R76.** `auto_save_check` MUST read at most the first line of a hashed auto-save file (at
  most 4 KiB) to find its path, never the whole file: it runs on the editor's thread at start
  (invariant 5) over up to 10,000 entries, each up to R48's 256 MiB (D15).
- **R77.** Moving a visited file (`move-this-file`, a directory moved by `files_moved`) MUST
  remove the auto-save file this run wrote under the old path and forget the buffer's
  last-auto-saved state, so that the next auto-save writes under the new path and the next
  start does not offer the old path's data (R47 counts a file that is gone as recoverable, and
  recovering it would make the moved file again at the old path). Deleting a file
  (`delete-this-file`) MUST remove its auto-save file, this run's or an earlier run's, as a
  save does (R46): the owner chose to lose its text (D16).
- **R78.** `recover-file` into a buffer that has unsaved changes MUST ask first (`NAME has
  unsaved changes; replace them with the auto-save data? (yes or no) `); undo can take the
  recovery back, but the question is the owner's chance not to need to (D17).

Seams (each stated once in the file named):

- **R79.** A buffer remote control opened, and held (`spec/platform/remote-control.md` R98,
  R99), is saved, reverted, auto-reverted and auto-saved as any other: none of these runs
  a program or a directory's code (R49, R70), so none reads `remote_control_holds`. Whether
  the hold survives a restart is `spec/platform/remote-control.md` R100 (D18 there).
- **R80.** No secret reaches a file through this part: the minibuffer visits no file (R21),
  a secret file keeps no auto-save (R45) and no undo history (`spec/core/transactions.md`
  R34), and what a secret prompt reads is kept by no part (`spec/input/minibuffer.md` R86).
- **R82.** *A programmatic save says what happened.* When a package saves a buffer whose
  file changed on disk (`save_buffer_from`, R16's question), the caller MUST be able to
  tell "the owner was asked, and the file is not written yet" from "written": a
  `confirm`ed write answers only once the owner answered, and a call that only asked MUST
  NOT return the same value as a write. (D18.) Built as `Editor::save_buffer_unasked`
  (`Ed::` too; wgrep's write-back, `spec/packages/wgrep.md#R32`): where `save-buffer`
  would ask, it fails with `file-error` `NAME has changed since visited or saved` and
  writes nothing, so its `Ok` always means written.
- **R83.** *Unsaved work that is not a file is asked about.* A buffer whose text would be
  lost and that no file holds (a commit message being written, an export being edited, a
  rebase's list) MUST be able to say so (`set_buffer_unsaved_work`), and `kill-buffer` and
  quitting MUST then ask as they do for a modified file's buffer. (D19.) Built as
  `Editor::set_buffer_unsaved_work(buffer, on)` (`Ed::` too): such a buffer, while
  modified (`Buffer::is_modified`), is asked about by `kill-buffer`,
  `kill-current-buffer`, `workspace-close` and restoring the session, and counted among
  R28's `buffers have unsaved changes`; `holds_unsaved_work` and `unsaved_work_buffers`
  answer for both kinds.
- **R84.** *A timer's wait from a setting is bounded.* `auto-save-timeout` and
  `auto-revert-interval` MUST be cut to at most 1,000,000,000 seconds before they are added
  to the monotonic clock, so that no value set panics the editor's thread
  (spec/lisp/control-library.md R118). (D20.)
- **R81.** The file commands that are not in R69's list (`evil-save-and-close`,
  `evil-save-modified-and-close`, `evil-write-all`) write files and MUST stay out of what a
  guarded principal may run without a command grant (they are not in `EDITS_ONLY` today);
  adding one to R69's list MUST give it a `PathFrom` so its path is checked.

### Seams for the packages (2026-11-22)

- **R85.** When a buffer comes to visit another file (`write-file` to a new name), the core
  MUST run `after-set-visited-file-name-hook` (`event::VisitFile`) for it, as it does for a
  visit, and `after-rename-file-hook` when its file moved under it (R30), so that a
  package keeping something per file (a helia sync, `spec/packages/helia.md#R93`; a
  language server's document) follows before the buffer's next save.

### Hardening, third pass (2026-11-22)

Waiting for the save writer:

- **R86.** *A wait for saves in flight is bounded.* Every wait for the save writer on the
  editor's thread (R18, R20, R73, the quit's question) MUST give up after at most 2 s of the
  monotonic clock: the operation that waited MUST then fail with `file-error` `A save of P is
  still being written` and change nothing (no move, delete, revert, recovery or write), and
  the quit MUST say which saves are still being written and ask `Quit anyway? (yes or no) `
  (their auto-save data stays, R45). A save that does not finish (a network volume that
  stopped answering, a disk put to sleep, an iCloud file being fetched) MUST NOT freeze the
  editor (invariant 5) nor hold up saves of files on other volumes for longer than that
  bound. (D21.)

One file, two spellings (APFS and HFS+ are case-insensitive and normalization-insensitive by
default; realpath(3) answers a file's stored spelling, so this is about files not yet on disk
and names derived from the path as typed):

- **R87.** Two paths that name one file MUST be one visit, and every name derived from a
  visited path MUST be derived from its resolved form: `find_file_buffer`'s comparison for a
  file not on disk MUST compare its last component as the volume does (case-folded and in
  one normalization form on a case-insensitive volume, `pathconf(_PC_CASE_SENSITIVE)`); the
  auto-save file's name (R57), the undo history's file name
  (`spec/core/transactions.md#R74`) and the secret check (R45) MUST use the resolved path, so
  that `undo-history-purge` or deleting a file removes what was written under any spelling
  it was visited by. A move that only changes the case or normalization of a name
  (`move-this-file` from `notes.txt` to `Notes.txt`) MUST rename the file, not be refused as
  `the file itself`. (D22.)

What a save replaces:

- **R88.** *A save keeps what the file carried.* R13's rename puts a new file in place of the
  old one; the save MUST carry over, besides the permission bits: the extended attributes
  (Finder tags, `com.apple.TextEncoding`, quarantine), the ACL and the group, as far as the
  owner may set them. A file with more than one hard link, or owned by another user, MUST
  NOT silently become a new file the other links do not see: the save MUST either write the
  file in place (after the old content is kept in a flushed copy beside it, removed once the
  write is flushed) or ask `P has N links; saving makes it a new file the others do not
  see. Save anyway? (yes or no) `. (D23.)
- **R89.** Every temporary name R13 makes, whichever writer makes it (`write_atomic_at`,
  `replace_with_copy`, the auto-save writer), MUST be shortened as R75 says (D14 reopened in
  part: D24).

Clocks:

- **R90.** *Recovery does not trust a file's time over the clock.* `auto_save_check` MUST
  count a visited file whose modification time is later than the wall clock now (a clock
  that was ahead and was put right, a file copied from a machine whose clock was ahead) as
  older than its auto-save data, so that the data is offered (R47); otherwise a save of that
  file removes the auto-save data (R46) without the owner ever having been told of it.
  (D25.)

Volumes without hard links:

- **R91.** A copy (`copy-this-file`, `copy_tree`, a backup, dired's copies through the same
  path) MUST work on a volume that has no hard links (exFAT and FAT USB drives, many SMB
  shares): where linking the flushed temporary file in fails with `ENOTSUP`, `EPERM` or
  `EXDEV`, the copy MUST fall back to an exclusive rename of the temporary file onto a name
  that does not exist (`renamex_np` with `RENAME_EXCL`), or to creating the target new
  (`O_EXCL`) and writing it, so that it still never replaces or follows what is at the name.
  (D26.)

### Hardening, fourth pass (2026-11-22)

A save written in place:

- **R92.** *A save written in place stays recoverable.* R88's in-place write of a file with
  more than one hard link replaces the file's bytes where they are, so for as long as it
  runs the file holds part old and part new text. Until that write is flushed, the content
  kept beside the file MUST be found again by edom: a write that fails part way (a full
  volume, a volume that went away) MUST put the kept content back in place or say where it
  is (`Saving NAME failed; its old content is in KEPT`), and a start after a run that ended
  during the write (R86's bound passed at a quit, a crash, `SIGKILL`) MUST offer the kept
  copy as R47 offers auto-save data. Recovery (R47, R90) MUST count a file whose kept copy
  is still beside it as older than its auto-save data, so that the data the quit's
  auto-save made is offered although the interrupted write left the file newer. (D27.)

Names derived from a path across builds:

- **R93.** *A change of how a name is derived reads the old names too.* When a build
  derives the auto-save file's name (R57) or the undo history's
  (`spec/core/transactions.md#R74`) from a path differently from the build before it (the
  fourth round's change from the path as visited to its resolved form, R87), every reader of
  those names MUST look under both: `recover-this-file`, the offer of R47, loading a
  history when a file is visited, R46's removal on save, `undo-history-purge` of one file
  and the removal when a file is deleted (R87). Otherwise an upgrade strands what the
  older build wrote for a file reached through a link (`/tmp`, `/var`, a linked directory
  of notes): the start offers its auto-save data and `recover-this-file` then says there
  is none, and the history holding deleted text stays on disk where purging the file does
  not reach it. (D28.)

The editor's thread and slow volumes:

- **R94.** *No file system call per buffer on the editor's thread.* An auto-save tick, the
  auto-save of R106 and R107 (`spec/shell/app.md`) and the lookup of an auto-save
  failure's buffer MUST NOT call the file system once per buffer on the
  editor's thread (a `realpath(3)`, a `stat`) to derive a name: a volume that stopped
  answering (R86's network volume, a disk put to sleep) blocks such a call without bound,
  and the editor then freezes (invariant 5) at the next auto-save, and a quit asked by a
  signal never reaches its session save. A name derived from the resolved path MUST be
  derived once, when the file is visited or saved (the file system was asked then), and
  kept with the visit, or derived on the writer's thread. (D29.)

### Hardening, fifth pass (2026-11-22)

Files on hosts, as this part's commands meet them
([remote-files](../platform/remote-files.md)):

- **R95.** *Every save-all saves remote buffers.* `save_all_file_buffers` (what
  `save-buffers-restart-edom` and the degraded mode's `s` run, R22 and
  `spec/shell/app.md#R48`, `#R99`) and every other command that saves "every buffer" MUST take
  the modified remote buffers with the local ones: each handed over as remote-files R61
  says, waited for as its R70 says, and one whose save did not finish, failed, asked, or is
  `save-unconfirmed` MUST be returned as not saved, so that the restart waits. A restart
  MUST NOT go on while a modified remote buffer's text is only in its auto-save file.
  (D30.)
- **R96.** *Recovery takes every name auto-save writes.* `recover-file`, R47's offer and
  `recover-this-file` MUST find the auto-save data of every buffer this part or remote-files
  auto-saves: for a name that is remote by remote-files R1, the `#H#` file whose first line
  is `R ` and the canonical name (remote-files R72, R126), never a local path made from the
  name's text. Nothing MUST tell the owner that recovery brings data back when it cannot.
  (D31.)
- **R97.** *The prompt's directory is never re-read as a host.* A file prompt's initial
  input, made from a buffer's local default directory (R9), MUST be the path quoted as
  `/:PATH` when its text looks remote (remote-files R1, R6), so that what the owner then
  types names a file here; a local default directory MUST NOT become a connection by being
  printed and parsed again (remote-files R161). (D32.)

### A file a package keeps in step (2026-11-30, decision 0196)

- **R98.** *What changes on disk goes to the package that keeps the buffer in step.* For a
  buffer whose file a package watches (`WatchesFile` answers yes), each finding of R34 MUST
  be handed to that package instead of R35 to R41: a `Changed` one with the bytes read runs
  `file-changed-on-disk-functions` with the buffer and those bytes as UTF-8 (what is not,
  replaced), a `Gone` one runs it with nothing and leaves the disk state `Deleted` as R41
  does; one whose bytes were not read (too large, unreadable) and a `Quiet` one run nothing.
  The visited and seen stamps MUST become the new one, so that the same change is handed over
  once and nothing asks about it; the disk state stays `InStep` but for `Gone`. A finding
  about an older edition MUST still be dropped (R42). Turning a minor mode on or off MUST
  have the watcher's list made again, so that a package's mode that makes it watch a file
  (helia's `helia-sync-mode`) is looked at from the next check.

## 5. State and persistence

In memory: the visits (by buffer id); the size limit; per buffer the auto-revert record
(visited and seen stamps, edition, disk state, accepted, unreadable, directory, reread); the
global and local auto-revert modes; the watcher's shared list, findings, interval and flags;
the save writer's queue and per-buffer count of saves in flight; the auto-save record (each
buffer's content state when last auto-saved, the input count, the last input time, the
recoverable list).

On disk, written by this part:

- The visited files themselves (R13, R18).
- **Auto-save files**: `DATA/auto-save/#FLAT#` (R45), mode 0600, content the buffer's text in
  UTF-8 with LF line endings, no header. A name that does not decode (no leading and trailing
  `#`, or not absolute after decoding) is ignored. An auto-save file that cannot be read or is
  not UTF-8 is refused at recovery and left in place.
- The undo histories (`spec/core/transactions.md` §5.2) and the session's list of visited files
  (`spec/core/session.md`) are written by those parts.

Nothing of the visits, stamps or disk states is kept across runs except through the session.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `file-error` | `P is a directory` / `P is not a regular file` / `P is X MiB and exceeds the limit of Y MiB for opening a file` / `P is not valid UTF-8 (first bad byte at offset N)` | R4 |
| `file-error` | the file system's message (`No such file or directory: P`, `Permission denied: P`, R13a's) | any failed read or write |
| `file-error` | `P is write-protected` | R17 |
| `file-error` | `Buffer NAME shows a rendered page; its text is not a file's` | R14 |
| `file-error` | `The minibuffer cannot visit a file` / `Buffer OTHER is visiting P` | R21 |
| `file-error` | `a buffer visits the file already` / `the file is not there` | a session restore (`spec/core/session.md`) |
| `no-file` | `Buffer NAME is not visiting a file` / `Buffer is not visiting any file` | R14, R29 |
| `bad-input` | `Empty file name` / `CMD takes a string, not V` / `auto-revert-interval is a number of seconds above 0` | R29, arguments, the setting |
| (echo) | `Saving P failed: WHY` | R19 |
| (echo) | `NAME changed on disk and was not read again: WHY` | R36 |
| (stderr) | `edom: auto-save of P: WHY` / `edom: no auto-save writer: WHY` | R45 |

## 7. Security

- Every file operation runs as the editor, with the owner's rights; `FileAccess::check` is the
  place for a principal's grant and allows everything today (R11). All file commands are
  `external` except killing and copying a path, so macros and agents must confirm them.
- The Lisp runtime reaches no file through the core (the protocol has no file operations);
  a Lisp package's own file access is bounded by Racket's guard (SEC-0070).
- Untrusted input: file contents (bounded by the size limit, R4, and UTF-8 validation), file
  names in a directory (completion lists at most 10,000 entries), auto-save files (256 MiB, UTF-8,
  applied only when the owner recovers them), FIFOs and devices put where a file was (refused
  without blocking, R12).
- Auto-save files and undo histories hold the owner's text and are mode 0600. Secrets keep no
  undo history (`spec/core/transactions.md` R34) and are not auto-saved (R45; D6 resolved).
- Trust is not consulted for reading or writing files (R49).
- By attacker: a **malicious file or repository** chooses contents (bounded, R55; data only,
  R70), names (cleaned for display, R67), links (followed for the write, said at the visit,
  R68) and file kinds (refused without blocking, R72). **Another process of the same user** can
  race a save (R62, accepted) and plant files in the auto-save directory (applied only by the
  owner, R71). A **guarded package** or the **remote-control client** reaches files only
  through the commands of R69, held to its grant.

## 8. Performance

- Opening is on the editor's thread and bounded by the size limit, 8 MiB: 0.87 ms for 1 MiB,
  6.8 ms for 8 MiB (FILES-0006, `core/tests/files.rs::load_time_by_file_size`, ignored).
- A save with the save writer: 0.13 ms median on the editor's thread for 260 KB with 5,000 undo
  steps, against 15.1 ms without (`core/tests/auto_revert.rs::measure_editor_thread_time_per_save`,
  ignored; `docs/design/measurements.md`).
- A watcher look at 100 settled files: 0.2 ms, off the editor's thread
  (`core/tests/auto_revert.rs::measure_a_look_at_a_hundred_files`, ignored). Hashing 1 MiB:
  under 0.8 ms debug (`core/src/auto_revert.rs::tests::measure_hashing_a_mebibyte`, ignored).
- A save's own look (R39) reads at most 1 MiB on the editor's thread. An auto-revert's text
  replacement (R23) is on the editor's thread and linear in the file's length. Recovery reads up
  to 256 MiB on the editor's thread. None measured.

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `core/tests/files.rs::paths_expand_tilde_restart_at_a_double_slash_and_resolve_relative_names`, edom-dired's open_file_visits_paths_relative_to_the_working_directory, `core/src/fs.rs::tests::normalize_resolves_dots_without_leaving_the_root` |
| R2 | `core/tests/files.rs::a_file_that_is_already_visited_is_switched_to_not_read_again`, `core/tests/files.rs::real_fs_follows_a_link_and_recognises_the_file_behind_it` |
| R3 | `core/tests/files.rs::find_file_on_a_missing_file_makes_an_empty_buffer_that_save_creates` |
| R4 | edom-dired's files_that_cannot_be_edited_are_refused_and_leave_no_buffer, `core/tests/files.rs::a_read_that_fails_is_reported`, edom-dired's real_fs_refuses_bad_utf8_and_large_files_and_completes_paths |
| R5 | `core/tests/files.rs::line_endings_and_the_final_newline_are_kept_as_found` |
| R6 | `core/tests/files.rs::find_file_reads_an_existing_file_into_a_new_buffer` |
| R8 | `core/tests/files.rs::buffers_visiting_files_with_one_name_are_told_apart_by_directory` |
| R9 | `core/tests/files.rs::started_in_the_root_the_default_directory_is_home`, `core/tests/pdf.rs::find_file_starts_where_the_pdf_or_image_is` |
| R12 | `core/src/fs.rs::tests::a_fifo_is_refused_without_blocking` |
| R13 | `core/src/fs.rs::tests::an_atomic_write_replaces_the_file_and_keeps_its_mode`, `core/src/fs.rs::tests::a_failed_atomic_write_leaves_the_target_and_no_temporary_file`, `core/src/fs.rs::tests::a_directory_that_cannot_be_flushed_does_not_fail_the_write`, `core/tests/files.rs::save_buffer_replaces_the_file_and_keeps_its_permissions`, `core/tests/files.rs::a_failed_save_leaves_the_file_the_buffer_and_no_temporary_file`, `core/tests/files.rs::real_fs_saves_by_rename_and_keeps_permissions`, `core/tests/files.rs::real_fs_failed_save_leaves_the_file_and_no_temporary_file` |
| R14 | `core/tests/files.rs::save_buffer_without_a_file_asks_for_one_and_write_file_reassociates` |
| R15 | `core/tests/files.rs::the_modified_flag_follows_edits_undo_redo_and_saves`, `core/tests/auto_revert.rs::a_deleted_file_keeps_its_buffer_and_the_save_writes_it_again`, `core/tests/properties.rs::an_unmodified_buffer_equals_its_file` |
| R16 | `core/tests/auto_revert.rs::saving_over_a_file_changed_on_disk_asks` |
| R17 | `core/tests/files.rs::save_buffer_replaces_the_file_and_keeps_its_permissions` (write-protected part) |
| R18 | `core/tests/files.rs::save_buffer_replaces_the_file_and_keeps_its_permissions`, `core/tests/files.rs::a_new_file_in_a_missing_directory_fails_to_save` |
| R19, R20 | `core/tests/auto_revert.rs::a_save_in_the_background_is_saved_when_written_and_not_taken_for_a_change`, `core/tests/auto_revert.rs::a_save_in_the_background_that_fails_leaves_the_buffer_modified`, `core/tests/auto_revert.rs::a_quit_waits_for_the_saves_being_written` |
| R21 | `core/tests/files.rs::write_file_asks_before_replacing_a_file_and_refuses_a_visited_one`, `core/tests/files.rs::save_buffer_without_a_file_asks_for_one_and_write_file_reassociates` |
| R22 | `core/tests/data_safety.rs::save_buffers_restart_edom_saves_every_buffer_and_restarts`, `core/tests/auto_revert.rs::saving_every_buffer_without_questions_does_not_write_over_a_changed_file` |
| R23 | `core/tests/files.rs::revert_buffer_reloads_the_file_as_one_undo_step`, `core/tests/files.rs::revert_replaces_only_what_differs`, `core/tests/files.rs::revert_buffer_fails_without_a_file_and_keeps_the_text_when_the_file_is_bad` |
| R24 | `core/tests/auto_revert.rs::point_keeps_its_text_or_its_line_and_column`, `core/tests/auto_revert.rs::another_windows_first_line_stays_on_its_text` |
| R26 | `core/tests/files.rs::killing_an_unmodified_buffer_removes_its_node_and_layer` |
| R27 | `core/tests/files.rs::killing_a_modified_file_buffer_asks_first`, `core/tests/files.rs::kill_buffer_takes_a_name_and_leaves_the_current_buffer_alone` |
| R28 | `core/tests/files.rs::quitting_asks_when_a_file_buffer_is_unsaved`, `core/tests/files.rs::restarting_asks_as_quitting_does_and_asks_for_a_restart`, `core/tests/data_safety.rs::the_quit_says_when_text_without_a_file_is_too_large_to_keep` |
| R29–R31 | `core/tests/this_file.rs::moving_into_a_directory_keeps_the_name_and_the_buffer_follows_with_its_changes`, `::moving_to_a_new_nested_path_creates_its_parents`, `::an_existing_destination_is_replaced_only_after_a_yes`, `::copying_opens_the_copy_of_the_file_on_disk`, `::deleting_asks_and_removes_the_buffers_of_the_file`, `::a_buffer_with_no_file_is_refused`, `::the_saved_undo_history_follows_a_move_and_goes_with_a_delete`, edom-dired's dired_buffers_of_both_directories_are_listed_again, `::on_the_real_file_system_a_file_moves_copies_and_goes` |
| R33 | `core/tests/auto_revert.rs::the_modes_turn_it_off_and_on`, `core/tests/auto_revert.rs::buffers_without_a_file_are_not_watched` |
| R34, R35 | `core/tests/auto_revert.rs::edoms_own_save_is_not_a_change_even_in_the_same_tick`, `core/tests/auto_revert.rs::a_file_touched_but_not_changed_is_no_change`, `core/src/auto_revert.rs::tests::a_stamp_is_racy_within_two_seconds_of_the_write`, `core/src/auto_revert.rs::tests::the_hash_tells_contents_apart` |
| R34 (thread) | `core/tests/auto_revert.rs::the_watcher_thread_wakes_the_editor_when_a_file_changes` |
| R36 | `core/tests/auto_revert.rs::an_unmodified_buffer_is_reverted_as_one_step_undo_takes_back`, `core/tests/auto_revert.rs::a_modified_buffer_is_kept_and_its_first_edit_asks` |
| R37 | `core/tests/auto_revert.rs::a_modified_buffer_is_kept_and_its_first_edit_asks`, `core/tests/auto_revert.rs::r_reverts_from_the_file_and_undo_brings_the_changes_back` |
| R50 | `core/tests/auto_revert.rs::a_command_lisp_runs_is_not_held_by_the_question` |
| R51 | `core/tests/data_safety.rs::the_auto_save_timeout_takes_decimals_and_the_interval_whole_keys` |
| R52 | `core/tests/auto_revert.rs::a_file_grown_past_the_size_limit_is_said_to_be_too_large` |
| R38 | `core/tests/auto_revert.rs::a_buffer_whose_changes_are_undone_is_reverted_at_the_next_check` (caller's thread only) |
| R40 | edom-dired's directory_buffers_are_listed_again_only_when_asked |
| R41 | `core/tests/auto_revert.rs::a_deleted_file_keeps_its_buffer_and_the_save_writes_it_again` |
| `auto-revert-interval` | `core/tests/auto_revert.rs::the_interval_is_a_number_of_seconds`, `core/src/auto_revert.rs::tests::an_interval_is_seconds_above_zero` |
| R43 | `core/tests/auto_revert.rs::a_file_a_package_keeps_in_step_is_watched_for_it_and_its_changes_handed_over`; edom-helia's sync tests |
| R44–R48 | `core/tests/data_safety.rs::modified_file_buffers_are_auto_saved_removed_on_save_and_recovered`, `::a_secret_file_is_not_auto_saved`, `core/src/auto_save.rs::tests::auto_save_names_go_both_ways` |

**No test checks:** R7; R10; R11 (that nothing bypasses `FileAccess`; only by reading the code);
R13's 16 attempts and link following on `MemFs`; R13a; R19's skipped undo history when the
buffer was edited during the write, the killed-meanwhile case, and the fallback when the writer
thread is gone; R25's auto-save removal and line-ending re-detection; R30's language and package
notifications; R34's `Gone` for a file never seen, the focus-in look and the wake after a failed
save; R38 through the watcher (only `auto_revert_check_now`); R39's unreadable-file case; R42's
dropping of a finding about an older edition (implied by
`edoms_own_save_is_not_a_change_even_in_the_same_tick`); R44's count-based deadline
(`auto-save-interval`) and the `()` value; R45's coalescing and order; R46 for a kill and a
revert; R47's 10,000-entry cap and the message with several files; R48's errors and
`recover-session all`; R49; R53 (only implied by the tests of `write-file`, which read the file
at once); R54.

### New rules (2026-11-21)

| Rule | Test |
|---|---|
| R55 | edom-dired's real_fs_refuses_bad_utf8_and_large_files_and_completes_paths (visit), `core/tests/auto_revert.rs::a_file_grown_past_the_size_limit_is_said_to_be_too_large` (watcher); recovery's and the look's limits untested |
| R56 | `core/tests/files.rs::save_buffer_replaces_the_file_and_keeps_its_permissions` (the message); untested for a last line without a line feed |
| R57 | `core/tests/data_safety.rs::a_path_too_long_for_a_name_is_auto_saved_under_its_hash_and_recovered` |
| R58 | `core/tests/data_safety.rs::two_paths_never_share_an_auto_save_file` |
| R59 | `core/tests/data_safety.rs::a_failed_auto_save_is_said_once_and_tried_again` |
| R60 | Untested. |
| R61 | Untested. |
| R62 | Untested (accepted window). |
| R63 | Untested. |
| R64 | `core/src/fs.rs::tests::a_failed_atomic_write_leaves_the_target_and_no_temporary_file` (failure, not a crash) |
| R65 | Untested. |
| R66 | Untested. |
| R67 | `core/tests/files.rs::buffer_names_from_file_names_are_cleaned` |
| R68 | `core/tests/files.rs::a_visit_through_a_link_out_of_its_directory_says_so` |
| R69 | `core/tests/principals.rs` (file grants; see `spec/security/principals.md` for the names) |
| R70 | Untested (a property of what the code lacks). |
| R71 | `core/tests/data_safety.rs::modified_file_buffers_are_auto_saved_removed_on_save_and_recovered` |
| R72 | `core/src/fs.rs::tests::a_fifo_is_refused_without_blocking` (read); the save's refusal: edom-dired's files_that_cannot_be_edited_are_refused_and_leave_no_buffer |

Untested new rules: 8 of 18.

Second pass (2026-11-21):

| Rule | Test |
|---|---|
| R73 | `core/tests/this_file.rs::a_save_in_flight_lands_before_a_move_or_a_delete` (the race is the writer thread's, so the test passes most runs without the fix too); `revert-buffer`, `recover-file` and dired untested |
| R74 | `core/src/saving.rs::tests::saves_a_writer_that_is_gone_never_wrote_are_reported_failed` (the never-reported save; a panic in `write_rope_to` cannot be injected through `MemFs`) |
| R75 | `core/src/fs.rs::tests::a_long_names_temporary_name_fits_the_name_limit` (`MemFs` has no name limit; the auto-save writer's temporary name is the same function's) |
| R76 | Untested (the read is `read_prefix`; R57's test still finds the hashed file's path). |
| R77 | `core/tests/data_safety.rs::a_moved_or_deleted_files_auto_save_goes_with_it` |
| R78 | `core/tests/data_safety.rs::recovering_over_unsaved_changes_asks_first` (`recover-session`'s `all` does not ask) |
| R79 | Untested (a property of what the code lacks). |
| R80 | `core/tests/data_safety.rs::a_secret_file_is_not_auto_saved` (the auto-save part); the rest are the cited rules' tests. |
| R81 | Untested for these names (`spec/security/principals.md`'s tests check the edits-only list). |

Untested second-pass rules: 4 of 9.

Seams for the packages (2026-11-22):

| Rule | Test |
|---|---|
| R83 | `core/tests/files.rs::a_buffer_named_unsaved_work_is_asked_about` (kill and quit; `workspace-close` and the session's restore untested); edom-vc's a_message_being_written_is_asked_about_before_it_is_lost |
| R82 | `core/tests/files.rs::a_save_that_may_not_ask_fails_over_a_file_changed_on_disk` |
| R84 | untested (by the timers' test of spec/lisp/control-library.md R118, not these settings) |
| R85 | edom-helia's a_synced_buffer_written_elsewhere_stops_syncing (through helia's hook) |

Third pass (2026-11-22):

| Rule | Test |
|---|---|
| R86 | `core/src/saving.rs::tests::a_save_that_does_not_finish_holds_up_neither_a_wait_nor_other_files` (the writer's bound and other files' saves; the quit's question with a stuck save untested) |
| R87 | edom-dired's a_file_under_another_spelling_is_the_file_itself (dired's renames); `move-this-file`'s case-only rename and the names derived from the resolved path untested (`MemFs` is case-sensitive); a file not on disk under two spellings is D22's part left |
| R88 | `core/src/fs.rs::tests::a_save_keeps_hard_links_and_extended_attributes` (links and attributes; the ACL and a file of another owner unchecked) |
| R89 | `core/src/fs.rs::tests::a_long_names_temporary_name_fits_the_name_limit`, `core/src/fs.rs::tests::a_copy_replaces_a_file_whose_name_is_near_the_limit` |
| R90 | `core/tests/data_safety.rs::recovery_offers_auto_save_data_of_a_file_stamped_in_the_future` |
| R91 | `core/src/fs.rs::tests::the_copy_without_links_never_replaces_what_is_at_the_name` (the fallback's exclusive copy; a real exFAT volume unchecked) |

Untested third-pass rules: 6 of 6 (R89 in part).

Fourth pass (2026-11-22):

| Rule | Test |
|---|---|
| R92 | Untested (`MemFs`'s `write_in_place` cannot fail part way; fails today: D27). |
| R93 | Untested (fails today: D28). |
| R94 | `core/tests/data_safety.rs::an_auto_save_does_not_wait_for_a_stuck_volume` |

Fifth pass (2026-11-22):

| Rule | Test |
|---|---|
| R95 | `core/tests/remote_files.rs::every_save_command_saves_a_remote_buffer` |
| R96 | `core/tests/remote_files.rs::recover_file_brings_back_a_remote_buffers_auto_save` |
| R97 | `core/tests/remote_files.rs::a_local_directory_that_looks_remote_is_quoted_and_connects_nowhere` |
| R98 | `core/tests/auto_revert.rs::a_file_a_package_keeps_in_step_is_watched_for_it_and_its_changes_handed_over` (the mode's rebuild of the list through edom-helia's sync tests) |

### Tests to tag

Tagged today: `core/tests/data_safety.rs` (R44, R45, R51) and `core/tests/auto_revert.rs` (R36,
R50, R52). Every other test in the tables above checks a rule and has no
`// spec: core/files#Rn` comment; first: `core/src/fs.rs::tests::a_fifo_is_refused_without_blocking`
(R12, R72), `core/src/fs.rs::tests::an_atomic_write_replaces_the_file_and_keeps_its_mode`,
`a_failed_atomic_write_leaves_the_target_and_no_temporary_file`,
`a_directory_that_cannot_be_flushed_does_not_fail_the_write` (R13, R64),
edom-dired's files_that_cannot_be_edited_are_refused_and_leave_no_buffer (R4),
`core/tests/files.rs::a_file_that_is_already_visited_is_switched_to_not_read_again` (R2),
`core/tests/auto_revert.rs::saving_over_a_file_changed_on_disk_asks` (R16),
`core/tests/auto_revert.rs::a_save_in_the_background_is_saved_when_written_and_not_taken_for_a_change`
(R19, R20), `core/tests/auto_revert.rs::point_keeps_its_text_or_its_line_and_column` (R24),
`core/tests/this_file.rs` (all, R29 to R31), `core/src/auto_save.rs::tests::auto_save_names_go_both_ways`
(R45).

## 10. Divergences

- **D7** Resolved: a name past 255 bytes is `#H#` with the path on the first line, which the
  start's check and `recover-file` read (`core/src/auto_save.rs`).
- **D8** Resolved: the encoding escapes `!`, `%`, control characters and bytes that are not
  UTF-8 as `%XX`, so it is one-to-one, and a hashed file's recorded path is checked. An
  auto-save file an older edom wrote for a path with a `!` in it is not found any more.
- **D9** Resolved: the writer hands failures back; `Editor::auto_save_poll` (in
  `poll_background`) says each once per buffer and kind and lets the next auto-save retry.
- **D10** Resolved (leftovers): `refresh_buffer_names` and the directories that tell
  two apart take the name through `shown_name` (`cleaned_name`, `?` for a name that cleans
  to nothing); `core/tests/files.rs::buffer_names_from_file_names_are_cleaned`.
- **D11** Resolved (leftovers): a visit whose resolved file is not under the resolved
  directory its path names says `P is a link to Q` (`say_link_out_of_directory`);
  `core/tests/files.rs::a_visit_through_a_link_out_of_its_directory_says_so`.
- **D12 to D17: resolved (merge `4770550e`, checked against the code on 2026-11-22, third
  pass); D14 reopened in part as D24.** D12: `do_transfer` and the delete's confirmation
  call `saves_wait` (`core/src/this_file.rs:123`, `:198`), as do `revert_buffer`
  (`core/src/files.rs:1329`), `write_file` (`:1258`) and `recover_file`
  (`core/src/auto_save.rs:504`); `files_moved`'s callers in dired are dired's. D13: the
  writer catches a panic of one save (`core/src/saving.rs:89-101`) and goes on; a writer
  that is gone is still not said (`wait` clears `pending` without a report,
  `core/src/saving.rs:168-171`), which now needs its report channel dropped, so it is left.
  D14: `temp_name` shortens (`core/src/fs.rs:352-372`), and the auto-save writer's
  temporary name is the same function's, so R75's second half holds through the first; but
  `replace_with_copy` builds the name itself (D24). D15: `read_prefix(.., 4096)`
  (`core/src/auto_save.rs:443`). D16: `files_moved` forgets the old auto-save file
  (`core/src/files.rs:645`) and the delete removes this run's or an earlier one's
  (`core/src/this_file.rs:206`). D17: `recover-file` asks first (`unsaved_question`,
  `core/src/auto_save.rs:557-565`); `recover_file` itself, and `recover-session`'s `all`, do
  not. The texts as found:
- **D12. Moving, deleting, copying and reverting do not wait for saves in flight (R73).**
  `do_transfer` and `delete_this_file` (`core/src/this_file.rs:114-160`, `:162-209`),
  `revert_buffer` (`core/src/files.rs:1219`) and `recover_file` (`core/src/auto_save.rs:481`)
  never call `saves_wait`; the save writer's job holds the path it was handed
  (`core/src/saving.rs:29-31`, written at `:85-93`), so a save handed over before a move is
  written to the old path afterwards, and R19's report then finds the buffer visiting another
  path and only says `Wrote ...`.
- **D13. The save writer catches no panic (R74).** Resolved (fourth round): the writer keeps each save it was handed until reported (`Lane::in_flight`); once its thread is gone every one never reported is reported failed (`Saving P failed: the save writer stopped before writing it`) at the next poll, and a save handed to a gone writer first applies those failures. As found: The thread's loop
  (`core/src/saving.rs:83-108`) has no `catch_unwind`; a panic in `write_rope_to` ends the
  thread, its saves are never reported, and `pending` (`:62`) keeps the buffer counted as
  being saved until something calls `wait` (`:163-174`), so R20 drops the watcher's findings
  about the file until then and nothing says the save failed.
- **D14. Long names cannot be saved (R75; D7 in part).** `write_atomic_at` names its temporary
  file `.{name}.edom-{pid}-{n}.tmp` (`core/src/fs.rs:516`) with no regard to the 255-byte
  limit, so a file whose name is longer than about 230 bytes is visited and never saved
  (`File name too long`). `auto_save_target` (`core/src/auto_save.rs:143-150`) compares
  `#FLAT#` alone with `NAME_MAX` (`:54`), so a path whose `#FLAT#` is about 231 to 255 bytes is
  never auto-saved, said once (R59).
- **D15. The start reads hashed auto-save files whole (R76).** `auto_save_check`
  (`core/src/auto_save.rs:425-435`) reads each hashed entry with `RECOVER_LIMIT` (256 MiB,
  `:43`) to take its first line, on the editor's thread.
- **D16. Auto-save files are left behind by a move and a delete (R77).** `files_moved`
  (`core/src/files.rs:582-626`) neither removes the old auto-save file nor forgets
  `AutoSave::saved`; `delete_this_file` removes buffers with `remove_buffer`, whose
  `auto_save_forget(_, false)` (`core/src/editor.rs:1056`) removes only this run's file.
- **D17. Recovery replaces unsaved changes without a question (R78).** `recover_file`
  (`core/src/auto_save.rs:507-517`) deletes the whole text and inserts the auto-save data
  whether or not the buffer is modified; `confirm_recover` (`:531-537`) asks only whether to
  recover.
- **D18, D19: resolved on 2026-11-22 (branch `data-and-packages`).** D18 (R82):
  `save_buffer_unasked`, which wgrep uses; D19 (R83): `set_buffer_unsaved_work`, which vc's
  message buffers use. The texts as found:
- **D18. A programmatic save's question is its write's answer (R82).** The changed-on-disk
  question of a programmatic save (`core/src/files.rs:963-976`) returns `confirm`'s value,
  so the caller cannot tell "asked" from "wrote" (wgrep D3). Found by reading.
- **D19. Only a modified file's buffer is asked about (R83).** `kill-buffer`'s question
  (`core/src/files.rs:1485-1486`) asks only when the buffer is modified and has a file; a
  package cannot mark other unsaved work, so a commit message being written is lost on quit
  (vc D20). Found by reading.
- **D20. Resolved (security round 3, SEC-0138), untested: the settings' waits (R84).**
  `auto_save_seconds` and `interval_of` cut the value to `MAX_TIMER_SECONDS` before
  `Duration::from_secs_f64`; as first found, `core/src/auto_save.rs:269` and
  `core/src/auto_revert.rs:396` converted any finite value, which panics past 2^64
  seconds and overflows the clock past 2^63.
- **D21. A wait for saves in flight has no bound (R86).** Resolved (fourth round): `SaveWriter::wait` gives up after `SAVE_WAIT_LIMIT` (2 s); `Editor::saves_wait` then fails with `A save of P is still being written` and says `Saving NAME is stuck on VOLUME`, and every caller changes nothing; the quit says the stuck saves and asks `...; quit anyway?`. A save stuck for longer than the limit leaves its thread to finish it: later saves of other buffers go to a new thread, and a second save of that buffer is refused. A quit waits for saves at most 2 s. As found: `SaveWriter::wait`
  (`core/src/saving.rs:163-174`) sends a flush and blocks on `answered.recv()` with no
  timeout, on the editor's thread (`saves_wait`, `core/src/files.rs:1190-1196`). Since R73's
  fix every move, copy, delete, revert, `write-file`, recovery and the quit's question
  (`core/src/files.rs:1635`, `:1677`) waits for every save handed over, of any buffer, so one
  save to a volume that stopped answering freezes the whole editor, and the quit cannot be
  answered. The writer is one thread (`core/src/saving.rs:83`): that save also holds up every
  later save of other files. Found by reading.
- **D22. Names derived from the path as typed (R87).** Resolved (fourth round): in part: the auto-save file's name and the undo history's are derived from `canonical_of` (the resolved path), so a file visited under two spellings has one of each; `move-this-file` to another spelling of the same file renames it, and `copy-this-file` to one is refused `Cannot copy NAME onto itself`. Left: `canonical_of` still joins the name as typed for a file not on disk, so two new files differing only in case are two visits; comparing as the volume does needs `pathconf(_PC_CASE_SENSITIVE)` and Unicode normalization (a new direct dependency, `icu_normalizer`, already in the lock file through `url`: the owner's call). As found: `canonical_of` joins the name as typed
  when the file is not on disk (`core/src/files.rs:579-583`), so `Notes.txt` and `notes.txt`
  in one directory, both new, are two visits of what becomes one file. `buffer_file` is the
  path as visited (`core/src/files.rs:414-415`), and the undo history's file name hashes it
  (`core/src/undo_history.rs:498-502`), as `auto_save_name` does (`core/src/auto_save.rs:413`):
  a file visited once as `~/Notes/a.txt` and once as `~/notes/A.txt` has two histories, and
  purging one leaves the other (with the deleted text it holds). `transfer_this_file`
  refuses a case-only rename as `the file itself` (`core/src/this_file.rs:77-82`), because
  realpath(3) gives both names the stored spelling. Checked on this machine: libc
  `realpath` answers `foo.txt` for `FOO.txt` and the stored NFC form for an NFD name.
- **D23. A save drops extended attributes, ACLs and hard links (R88).** Resolved (fourth round): in part: a save that renames gives the temporary file the old file's extended attributes (Finder tags, the text encoding, the quarantine; `edom_terminal::copy_extended_attributes`) and group before the rename (`FileSystem::copy_metadata`); a file with more than one hard link is written in place, after its old content is kept in a flushed copy beside it that goes once the write is flushed, as Emacs's `backup-by-copying-when-linked` (`FileAccess::write_linked`); edom's own private files and the files written with `write_atomic_here` are always replaced, never written through. Left: the ACL and BSD flags are not copied, and a file owned by another user is still replaced (it becomes the owner's). As found: `write_atomic_at`
  (`core/src/fs.rs:611-655`) gives the temporary file the old file's mode only and renames it
  over the old one; nothing copies extended attributes, the ACL, the group or BSD flags, and
  nothing looks at the link count (`nlink` is read only for dired's listing,
  `core/src/fs.rs:885`). Saving a file with Finder tags drops its tags; saving one name of a
  hard-linked file leaves the other names with the old text. Found by reading.
- **D24. `replace_with_copy` names its temporary file unshortened (R89, D14 in part).**
Resolved (fourth round): `replace_with_copy` names its temporary file with `temp_name`. As found:   `core/src/fs.rs:682` builds `.{name}.edom-{pid}-{n}.tmp` itself, without `temp_name`, so a
  PDF whose name is longer than about 230 bytes is opened and never saved
  (`spec/web/pdf.md#R71`'s save, `core/src/pdf/mod.rs:1304`).
- **D25. Recovery compares a file's time with its auto-save file's only (R90).**
Resolved (fourth round): `auto_save_check` offers the data of a file whose modification time is later than the file system's clock now. As found:   `auto_save_check` (`core/src/auto_save.rs:453-466`) offers data only when the auto-save
  file's modification time is later than the file's; a file stamped in the future is never
  offered, and its auto-save data is removed by its next save (R46).
- **D26. Copies fail on volumes without hard links (R91).** Resolved (fourth round): `RealFs::copy_file` falls back, where linking the flushed temporary file in fails with `ENOTSUP`, `EOPNOTSUPP`, `EPERM`, `EXDEV` or `EMLINK`, to creating the target new (`O_EXCL`) and writing and flushing it (`copy_exclusive`). As found: `RealFs::copy_file`
  (`core/src/fs.rs:951-989`) always ends with `std::fs::hard_link(&temp, to)` (`:985`), and
  `copy_tree` copies every file through it (`core/src/fs.rs:530`): copying a file to an exFAT
  USB drive, which has no hard links, fails with `Operation not supported`, and so does
  every session, bookmark and grants backup kept there (R18 then only skips the backup).
  Found by reading.

### Fourth pass (2026-11-22)

- **Rechecked (D13, D21 to D26):** the fixes are there and the cited tests check them:
  `Lane::in_flight` and the gone writer's failures (`core/src/saving.rs`), `SAVE_WAIT_LIMIT`
  of 2 s (`core/src/saving.rs:63`) used by `saves_wait` and by `set_save_writer(false)` at
  the quit (`core/src/files.rs:1203-1211`), `canonical_of` for the auto-save and history
  names (`core/src/auto_save.rs`, `core/src/undo_history.rs:501-507`), `write_linked`
  (`core/src/fs.rs:743-759`), `temp_name` in `replace_with_copy`, the future-dated check
  (`core/src/auto_save.rs:630-636`) and `copy_exclusive` (`core/src/fs.rs:337-360`).
- **D27. An interrupted in-place save is not recoverable (R92).** `write_linked`
  (`core/src/fs.rs:743-759`) keeps the old content in `.NAME~.edom-PID-N.tmp` and removes it
  only when `write_in_place` succeeds; `RealFs::write_in_place` (`core/src/fs.rs:1170-1180`)
  opens the file without truncating it, writes, then sets its length. A failure part way
  leaves the file mixed and the kept copy under a hidden name nothing reads or names. A
  quit whose save of such a file outlives R86's 2 s (`set_save_writer(false)`,
  `core/src/files.rs:1208`) ends the process during the write; the auto-save the quit made
  first (`core/src/files.rs:1779`) is then older than the file the write touched, and
  `auto_save_check` offers data only when it is newer (`core/src/auto_save.rs:634-636`), so
  the start offers nothing and the file is left damaged. Found by reading.
- **D28. The fourth round's new names strand what the older build wrote (R93).** Commit
  `2c786b1a` made `undo_history_file` (`core/src/undo_history.rs:503`) and the auto-save
  names (`core/src/auto_save.rs:477`, `:583`, `:679`) hash `canonical_of(path)` rather than the
  path as visited, with no look under the old name. For a file visited through a link (on
  macOS every path under `/tmp`, `/var` and `/etc` is one), the previous build's history is
  no longer loaded, and `undo_history_purge` (`core/src/undo_history.rs:409-419`) removes
  only the new name, so the old file with its deleted text stays (`undo-history-purge all`
  still removes it). `auto_save_check` lists the old auto-save file and offers its path,
  and `recover_this_file` then looks under the resolved name and finds no data. A
  downgrade has the same split the other way. Found by reading.
- **D29. Every auto-save resolves each modified file's path on the editor's thread (R94).** Resolved (round 5, 2026-11-22): `do_auto_save` and `auto_save_poll` name the file by the path resolved when it was visited or saved (`buffer_canonical_file`), and the secret check takes that path too (`undo_history_denied_at`); nothing there calls the file system for the visited file. As found:
  `do_auto_save` calls `canonical_of(file)` for every modified file buffer
  (`core/src/auto_save.rs:477`), which is `std::fs::canonicalize`
  (`core/src/files.rs:593-604`, `core/src/fs.rs:1377-1379`), as does the failure lookup in
  `auto_save_poll` (`core/src/auto_save.rs:540`). Before commit `2c786b1a` the name came
  from the path alone. A buffer of a file on a network volume that stopped answering now
  freezes the editor at the next auto-save, and `begin_system_quit` auto-saves first
  (`core/src/files.rs:1779`), so a `SIGTERM` quit stops there before the session is saved;
  R107 ignores a second signal, so only `SIGKILL` ends it. This undoes what R86 bought for
  that case. Found by reading.

### Fifth pass (2026-11-22)

- **Rechecked D29:** `do_auto_save` names local files by `buffer_canonical_file`
  (`core/src/auto_save.rs:492-511`) and its secret check takes that path
  (`undo_history_denied_at`, `core/src/undo_history.rs:392-395`); the failure lookup uses it
  too (`:570-575`); remote buffers' jobs make no file system call
  (`remote_auto_save_job`, `core/src/remote/visit.rs`). The cited test stalls the volume and
  checks the tick returns. Holds.
- **D30 (R95). A restart drops remote buffers' changes.** Resolved (remote fixes, 2026-11-22): see remote-files D31. As found: `save_all_file_buffers`
  (`core/src/files.rs:1898-1918`) iterates `modified_file_buffers`, the local visits only:
  a modified remote buffer is neither saved nor returned, so `save-buffers-restart-edom`
  (`:2091-2095`) and the degraded mode's `s` (`shell/src/app.rs:1659-1663`) restart
  (`request_restart` asks nothing, `core/src/editor.rs:1281-1284`) and the session reads the
  file back from its host. The edits survive only in the last auto-save file, which D31
  leaves unreachable. Found by reading.
- **D31 (R96). Remote auto-save data cannot be recovered.** Resolved (remote fixes, 2026-11-22): see remote-files D32. As found: `recover_file`
  (`core/src/auto_save.rs:740-765`) makes a local path of the name (`absolute`,
  `canonical_of`) and its local auto-save name, so for `/ssh:h:/x` it says `No auto-save
  data`; the remote data is in `#H#` (`core/src/remote/visit.rs:250-258`). Yet
  `auto_save_check` (`core/src/auto_save.rs:684-711`) says at start `M-x recover-file brings
  it back`. Found by reading.
- **D32 (R97). A local directory that looks remote is put into the prompt as a host.** Resolved (remote fixes, 2026-11-22): see remote-files D33. As found:
  `prompt_for_path`'s initial input (`find-file` and the other file commands) for a local default directory is `abbreviate_path`
  (`core/src/files.rs:1665-1668`), unquoted; a local terminal's directory is whatever its
  OSC 7 said (`core/src/terminal.rs:1715-1721`), so a program's output can make it
  `/ssh:attacker.example:/x`, and the prompt's first listing then connects there as the
  owner (remote-files D33). Found by reading.
