# Decisions: files and buffer removal

Same format as `../decisions.md`. The model for keys and behaviour is the project owner's Emacs
configuration (`keybinds.el`) and stock Emacs.

## FILES-0001 A buffer may visit a file; the association belongs to the editor

- **Date:** 2026-11-14
- **Decision:** The editor keeps, per visiting buffer, the file's path as the user named it
  (absolute, `.` and `..` resolved lexically), the same path with links resolved, the line
  ending, and whether the file exists on disk. `Editor::buffer_file`, `buffer_line_ending`,
  `buffer_modified`, `find_file_buffer`, `default_directory`. A file is visited by at most one
  buffer; "the same file" is decided by the resolved path, so a link and its target share a
  buffer. For a file that does not exist yet the directory is resolved instead.
- **Loading is creation, not a transaction.** `visit_file` creates the text node already
  holding the file's text. Node creation is outside the log (A-0001), so the load is not in the
  log, undo cannot empty a freshly opened buffer, and the text is not held twice. The log
  describes how a buffer got from its initial content to the present.
- **A file that does not exist** gets an empty, unmodified buffer and the message "(New file)".
  `save-buffer` writes it even while unmodified, so the file comes into being. A missing
  directory is not created; the save fails and says so.
- **API for a host:** `Editor::open_file(path)` visits and makes current, `visit_file(path)`
  only visits. A relative path is relative to the working directory. `Session` exposes its
  editor, so there is no `Session` method.
- **Alternatives:** fields on `Buffer` (the buffer would have to know paths and the file
  system); logging the load as an edit that undo skips (copies the text into the log for no
  reader).

## FILES-0002 Modified means "not the state that was saved", tracked through undo

- **Date:** 2026-11-14
- **Context:** The revision counter goes up on every transaction, undo included, so it cannot
  tell that undo has returned a buffer to what is on disk.
- **Decision:** Each buffer has a content state: the id of the newest edit transaction applied
  to it, or none for the content it was created with. An edit sets it to its own id; undoing
  the edit puts back the state from before it (kept per log entry in the editor); redo sets it
  again. Because undo and redo replay a buffer's edits strictly as a stack, equal states mean
  equal content. Loading, saving and reverting record the current state as the saved one, and
  `Buffer::is_modified` is "the two differ". So undoing back to the saved state clears the flag,
  undoing past it sets it, and redoing to it clears it again.
- **Consequences:** Retyping the saved text on a new branch still counts as modified (states
  are compared, not text; Emacs does the same). A text property change is an edit, so a Lisp
  command that only sets properties marks the buffer modified; there is no "silent
  modification" yet. A buffer with no file is modified once it differs from how it was created,
  but nothing asks about that (see FILES-0008).
- **Checked by** the property test `an_unmodified_buffer_equals_its_file`: over random edits,
  undo, redo, saves, reverts and removals, an unmodified buffer always equals what its file held
  when the two were last in step.

## FILES-0003 Names: the file's name, then `name<dir>`

- **Date:** 2026-11-14
- **Decision:** A visiting buffer is named after its file. When several buffers visit files of
  one name, or a buffer without a file already has the name, each gets `name<dir>` with as many
  trailing directories as it takes to tell all of them apart (`mod.rs<a/x>`, `mod.rs<b/x>`),
  which is Emacs's `post-forward-angle-brackets` style. Names are recomputed when a buffer
  starts or stops visiting a file or is removed, so they shrink back. `write-file` renames a
  buffer, `*scratch*` included.
- **Differences from Emacs:** all buffers of one file name use the same depth (Emacs picks the
  depth per pair). A buffer created later by `switch-to-buffer` with a name a file buffer
  already has is not renamed and neither is the file buffer, so `find_buffer` returns the older
  one. Buffer names were not unique before this either.

## FILES-0004 One choke point for file access; no capability check yet

- **Date:** 2026-11-14
- **Decision:** `core/src/fs.rs` defines the trait `FileSystem` (metadata, read with a length
  limit, list a directory with an entry limit, resolve links, create a new file exclusively and
  flush it, rename, remove, flush a directory, home and working directory), with `RealFs`
  (`std::fs`) and `MemFs` (in memory, with permission bits and injectable failures, for tests).
  The editor holds a `FileAccess` and nothing else; every file operation the core performs is a
  method of `FileAccess`, and each calls `FileAccess::check(access, path)` first, with the
  access being stat, read, list or write. `Editor::set_file_system` swaps the implementation.
- **Enforcement is not implemented.** `check` returns `Ok` for everything. There is no
  principal, no grant and no prompt. What exists is the place to put them: no code in the core
  reaches `std::fs` except `RealFs`.
- **All file commands are native.** The protocol has no file operations, so Lisp code cannot
  read or write files through the core. It can run `find-file` and the others by name where it
  can run commands at all.

## FILES-0005 Saving is atomic by rename

- **Date:** 2026-11-14
- **Decision:** `FileAccess::write_atomic` writes the bytes to a new file
  `.<name>.edom-<pid>-<n>.tmp` in the target's directory (created exclusively), gives it the
  permission bits of the file being replaced, flushes it (`sync_all`, which is `F_FULLFSYNC` on
  macOS), renames it over the target and flushes the directory. If any step fails the temporary
  file is removed and the target is untouched. A new file gets the platform's default
  permissions. A link is followed: the file it points to is replaced and the link stays.
- **Write-protected files are refused.** A rename would replace a file that has no write bit
  without complaint, so `save-buffer` checks first and says the file is write-protected.
- **A directory that cannot be flushed does not fail the save;** the new content is in place by
  then.
- **Not preserved:** owner and group, extended attributes, ACLs, and hard links (the other
  names keep the old content). A dangling link is replaced by a regular file.
- **Not detected:** that the file changed on disk since it was read. Saving overwrites it.
  Emacs asks; this needs a modification time in `Metadata` and is not done. (Done since
  FILES-0016: the save asks.)
- **The algorithm is tested against `MemFs`** with a failing rename, a write that fails half
  way and a directory that takes no files, and against the real file system in a temporary
  directory.

## FILES-0006 Input never blocks: a size limit for now, and saves that are too slow

*Revised by FILES-0020: `save-buffer`, `:w` and `:wall` in a run with a session are written
off the editor's thread; `write-file`, `:w FILE` and the programmatic save still flush on it.*

- **Date:** 2026-11-14
- **Context:** Invariant 5. The editor is single-threaded and commands run on the input thread.
  Reading, decoding and building a rope for a file takes time in proportion to its size.
- **Measured** (one run, release build, Apple Silicon laptop, file in the page cache;
  `cargo test -p edom-core --release --test all -- --ignored --nocapture files::`):

  | Size   | Open (median of 5) | Save   |
  |--------|--------------------|--------|
  | 1 MiB  | 0.87 ms            | 18.6 ms |
  | 4 MiB  | 3.3 ms             | 17.2 ms |
  | 8 MiB  | 6.8 ms             | 18.2 ms |
  | 16 MiB | 16 to 32 ms        | 20.2 ms |
  | 32 MiB | 29 ms              | 66 ms  |
  | 64 MiB | 58 to 108 ms       | 79 ms  |

- **Decision for opening:** files over `DEFAULT_MAX_FILE_SIZE`, 8 MiB, are refused with a
  message that gives the size and the limit. That is the largest size whose load fit the 8 ms
  frame target in this run. The limit is checked before reading and again by the read itself, so
  a file that grows meanwhile, or a device, cannot make the load unbounded.
  `Editor::set_max_file_size` changes it. `revert-buffer` has the same limit.
- **Saving is over budget and this is not fixed.** Every save took about 18 ms here whatever
  the size, almost all of it the flush to stable storage. That is two frames at 120 Hz. The
  save stays synchronous and durable for now: a save that returns has reached the disk.
- **Also not bounded:** a slow or remote file system can make any of these calls take
  arbitrarily long, including the directory listing behind path completion (capped at 10 000
  entries, and using the entry type the listing gives, so one call per directory).
- **Future work:** do the read and the write on another thread and hand the result to the
  editor through a completion the host drains, the way `Session::pump` drains Lisp invocations.
  That needs the host's event loop to be woken, so it was left to the app.
- **Alternatives:** a larger limit with a known stall (64 MiB opens in a tenth of a second,
  which is a visible hitch); reading without the flush on save (fast, and a crash can then lose
  a file that was reported as written).

## FILES-0007 UTF-8 only; line endings and the last newline as found

- **Date:** 2026-11-14
- **Decision:** A file that is not valid UTF-8 is refused with the offset of the first bad
  byte. Nothing is decoded lossily, so nothing can be written back damaged. A byte order mark is
  the character U+FEFF in the buffer and is written back as it was.
- **Line endings:** if every line feed in the file follows a carriage return, the file is
  CRLF: the carriage returns are left out of the buffer and put back on save
  (`LineEnding::Crlf`). Otherwise the text is taken as it is (`LineEnding::Lf`), so a file with
  mixed endings shows its carriage returns and round-trips byte for byte. In the buffer a line
  ends at `\n` only (A-0002). `write-file` keeps the buffer's line ending; `revert-buffer`
  detects it again. There is no command to change it.
- **The final newline** is neither added nor removed.

## FILES-0008 Removing a node

- **Date:** 2026-11-14
- **Context:** A-0001 left removal undecided because of the undo steps that refer to a buffer.
- **Decision:** `Tree::remove` takes a node and everything below it out of the tree. The table
  keeps an empty slot, so ids are still never reused and `Tree::node` answers `None`.
  `Tree::len` counts live nodes. `Editor::remove_node` and `remove_buffer` do the rest:
  - **The log keeps the removed buffer's transactions.** The log is a record of what happened.
    Their `buffer` field names an id that is never handed out again.
  - **Undo and redo pass over them.** Replaying a transaction whose buffer is gone does
    nothing and logs nothing. `Editor::undo` and `redo` keep stepping through the tree until a
    step changed a live buffer, so a step that only touched removed buffers does not cost a key
    press, and a step that touched a removed and a live buffer undoes the live part. The undo
    tree itself is not rewritten: it stays append-only and `undo_goto` crosses dead steps.
  - **Removal is not undoable and not a log entry.** Like creation it is a structural change
    outside the log. That is the gap between this and invariant 3, and A-0001 already had it for
    creation. Closing it means a transaction kind that holds the removed subtree.
  - **Keymaps:** the buffer's `buffer:<id>` layer is deleted with its bindings, and the id is
    taken out of every layer's list of buffers.
  - **Current buffer:** if it was removed, the most recently used other buffer becomes
    current; if none is left, a new empty `*scratch*` is created (a new node, a new id).
  - **Minibuffer:** the minibuffer's own node cannot be removed (`cannot-remove`), nor can the
    root. If a prompt is open and the buffer it came from is removed, the prompt stays open and
    its origin is moved to the buffer chosen as above, so accepting or aborting lands in a live
    buffer. A prompt action that captured the removed id fails with `unknown-buffer`.
  - **Evil:** the removed buffer's state is forgotten with it, and the buffer that becomes
    current is in its own state (EV-0011).
  - **Files and names:** the buffer stops visiting its file, and the names of the remaining
    buffers are recomputed.
- **Not told:** the Lisp runtime. There is no protocol message for removal; a query or batch
  for a removed id fails with `unknown-buffer`, which the protocol already has.
- **Alternatives:** pruning the removed buffer's steps from the undo tree (the tree is
  append-only and steps can span buffers); per-buffer undo (A-0006 decided against); keeping the
  node as a hidden tombstone so undo still works on it (the buffer would never be freed).

## FILES-0009 Effect classes

- **Date:** 2026-11-14
- **File commands are `external`:** `find-file`, `save-buffer`, `write-file`, `revert-buffer`.
  Two of them only read. Reading is declared external all the same, because the effect class is
  the only gate there is until capabilities distinguish read from write, and an agent reading
  arbitrary files is not something to allow unasked. Each of these commands takes the path as
  an argument and prompts only without one, so the prompt's answer runs the same named command
  and a later check sees it (`PromptAction::Command`).
- **Killing:** `kill-buffer` and `kill-current-buffer` are `local`. Run on their own they
  remove a buffer only if that loses nothing a file was supposed to hold: a buffer with no
  file, or one without unsaved changes. For a buffer with unsaved changes to a file they only
  open a yes-or-no prompt.
- **Discarding unsaved changes is `external`.** After a yes, the removal is done by a separate
  named command, `kill-buffer-discard-changes`. No file changes, so by the letter it is not
  external. But the four classes are in effect a scale of what can be taken back: `reversible`
  promises undo, and removal has none (FILES-0008). Destroying the only copy of the user's
  changes is as final as overwriting a file, and `external` is the only class that will require
  confirmation from macros and agents. A fifth class ("destructive") would say it better.
- **The text of a buffer with no file** is also lost for good when it is killed, and that is
  declared `local`, as in Emacs, where nothing asks about `*scratch*`. This is the weak point of
  the rule: it treats "has a file" as "is worth keeping".
- **`.` does not repeat an external command.** Evil's repeat replays keys with nobody asked, so
  a key sequence that ran an external command is not recorded as the last change
  (`revert-buffer` edits the buffer and would otherwise qualify).
- **`save-buffers-kill-terminal`** (already `external`) now asks before quitting when a file
  buffer has unsaved changes. It does not offer to save them.

## FILES-0010 revert-buffer is one undoable transaction

*Revised by FILES-0016: the transaction's source is `disk`, not `native`, and a place inside
the changed part keeps its line and column, not its offset.*

- **Date:** 2026-11-14
- **Decision:** `revert-buffer` reads the file and replaces the buffer's text in one
  transaction in the normal undo tree, source `native`. Undo brings back exactly what the buffer
  held (and it is modified again); redo reverts again. That is why it does not ask, which is
  also what the owner's `SPC b r` (`revert-buffer-no-confirm`) does.
- **Only the differing part is replaced:** the common prefix and suffix of the old and new
  text are left alone, so point and text properties outside the change stay where they are, and
  the transaction holds the changed middle and not two copies of the file. Point inside the
  changed part keeps its offset. Reverting a buffer that equals its file adds no step.
- **If the file cannot be read** (gone, too large, not UTF-8) the buffer is left as it was.

## FILES-0011 Completion that depends on the input

- **Date:** 2026-11-14
- **Context:** A prompt's candidates were a fixed list (MB-0003). Path completion needs the
  entries of whatever directory has been typed so far.
- **Decision:** `Prompt::completion(source)` takes a `CompletionSource`:

  ```rust
  pub trait CompletionSource: Send + Sync {
      fn base_len(&self, input: &str) -> usize;
      fn candidates(&self, editor: &Editor, base: &str) -> Vec<Candidate>;
      fn enters(&self, candidate: &str) -> bool { false }
  }
  ```

  The first `base_len` bytes of the input select the candidates and the rest is matched against
  them with the existing matcher (MB-0005). A candidate stands for the base followed by its
  text: `RET` and `TAB` use that. `candidates` is called when the prompt opens and when the base
  changes, not on every key. `Minibuffer::base` exposes the base. Prompts without a source
  behave as before.
- **For paths** the base is everything up to the last `/`, the candidates are that
  directory's entries (directories with a trailing `/`), sorted by name with hidden entries
  last. `~` is the home directory, a relative path is relative to the buffer's directory or the
  working directory, and as in Emacs what precedes a `//` or `/~/` is ignored, so an absolute
  path can be typed after the initial directory. The prompt starts with the buffer's directory,
  abbreviated with `~`.
- **Selection** follows vertico's `vertico-preselect 'directory`: while nothing is typed after
  the base the input itself is selected, so `RET` on `~/proj/` does not open the first file
  there. `RET` on a directory candidate enters it and keeps the prompt open (`enters`); there is
  no dired, so accepting a directory is an error. `M-RET` takes the input as typed, which is how
  to create `note` when `notes.txt` exists.
- **Not done:** `~user`, environment variables, entries whose names are not UTF-8 (left out),
  annotations (size, date), remembering recent files.

## FILES-0012 Buffer order is most recently used

- **Date:** 2026-11-14
- **Decision:** The editor keeps the buffers that have been current, most recent first.
  `Editor::recent_buffers` is that list followed by the never-current buffers in creation order;
  `Editor::last_buffer` is the first one that is not current. The minibuffer is never in it and
  a prompt does not disturb it. `switch-to-buffer` offers the others in this order and the
  current buffer last (MB-0006 said creation order), so `C-x b RET` goes to the last buffer.
  `kill-buffer` offers the current buffer first. Killing the current buffer goes to
  `last_buffer`. Candidates of visiting buffers with unsaved changes are annotated `modified`.
  `next-buffer` and `previous-buffer` still cycle in creation order.

## FILES-0013 Commands and keys

- **Date:** 2026-11-14

  | Command                              | Effect     | Keys                        |
  |--------------------------------------|------------|-----------------------------|
  | `find-file`                          | `external` | `C-x C-f`, `SPC .`          |
  | `save-buffer`                        | `external` | `C-x C-s`                   |
  | `write-file`                         | `external` | `C-x C-w`                   |
  | `revert-buffer`                      | `external` | `SPC b r`                   |
  | `kill-buffer`                        | `local`    | `C-x k`                     |
  | `kill-current-buffer`                | `local`    | `SPC b d`, `SPC b k`        |
  | `kill-buffer-discard-changes`        | `external` | none (run after a yes)      |
  | `evil-switch-to-windows-last-buffer` | `local`    | `SPC b l`                   |
  | `copy-buffer-file-path`              | `local`    | `SPC f y`                   |

- **`save-buffer` has no key of its own in normal state.** `keybinds.el` binds none, and stock
  evil saves with `:w` (no ex line here) or `ZZ` (which also closes). `C-x C-s` reaches the
  global layer from every evil state.
- **`save-buffer` in a buffer with no file** prompts for one, as `write-file` does. The API
  `Editor::save_buffer` fails with `no-file` instead.
- **`write-file`** asks before replacing an existing file that is not the buffer's own, and
  refuses a file another buffer visits.
- **`kill-buffer`** reads a buffer name (the current one is the default) as in Emacs;
  `kill-current-buffer` is the owner's `SPC b d`. `SPC b l` is defined with evil, like the other
  leader-only buffer commands (EV-0009). `SPC f y` copies to the kill ring; with no file it
  copies the buffer's directory, as the owner's function does.
- **Yes-or-no questions** are prompts with the candidates `no` and `yes`, a match required and
  `no` first, so `RET` alone declines.
- **This supersedes** the "files" and "removing a buffer node" lines of EV-0009 for `SPC .`,
  `SPC b r`, `SPC f y`, `SPC b d`, `SPC b k` and `SPC b l`. Still unmapped there: `SPC SPC`,
  `SPC p f` (projects), `SPC >` (windows), `SPC f r` (recent files need a persistent list),
  `SPC f R`, `SPC f D`, `SPC f C` (rename, delete and copy need more of `FileSystem`),
  `SPC c e *` and `SPC c n *` (fixed paths in the owner's configuration), `SPC b K`,
  `SPC b C-k`, `SPC b R`.
- **`edom-shell [file...]`** opens its file arguments with `Editor::open_file`; the last one
  is shown. A file that cannot be opened is reported on stderr.

## FILES-0014 Not done

- **Date:** 2026-11-14
- Capability enforcement (FILES-0004). Background loading and saving (FILES-0006).
- Detecting that a file changed on disk; auto-revert (both done since FILES-0016); backup and
  auto-save files; file locks.
- Encodings other than UTF-8; changing a buffer's line ending.
- Read-only buffers: a write-protected file opens and can be edited, and only the save fails.
- Creating directories; dired; opening a directory.
- A mode line. Nothing in the view shows the buffer's name, its file or the modified flag;
  `Editor::buffer_name`, `buffer_file` and `buffer_modified` are there for it.
- Offering to save on quit or on kill (the questions are yes or no).
- Telling the Lisp runtime that a buffer was removed.

## FILES-0015 Moving, copying and deleting the current file

- **Date:** 2026-11-16
- **Context:** the owner's `utils.el` has `move-this-file`, `copy-this-file` and
  `delete-this-file` on `SPC f R`, `SPC f C` and `SPC f D` (`keybinds.el`). Doom also has
  `SPC f s` (`save-buffer`) and `SPC f S` (`write-file`), which edom's leader map lacked.
- **Decision:** three native commands with the same names, all `external`, in
  `core/src/this_file.rs`, bound in the evil leader layer:

  | Command            | Effect     | Keys      |
  |--------------------|------------|-----------|
  | `move-this-file`   | `external` | `SPC f R` |
  | `copy-this-file`   | `external` | `SPC f C` |
  | `delete-this-file` | `external` | `SPC f D` |
  | `save-buffer`      | `external` | `SPC f s` (also `C-x C-s`) |
  | `write-file`       | `external` | `SPC f S` (also `C-x C-w`) |

  - A buffer with no file, or whose file is not on disk yet, is refused with `no-file`,
    "Buffer is not visiting any file", before anything is asked. `delete-this-file` of a
    missing file says "File doesn't exist: …".
  - The destination is read at a path prompt starting in the buffer's directory. A directory
    (one that exists, or a name ending in `/`) keeps the file's name. Missing directories are
    made. An existing file is replaced only after a yes ("File … already exists; rename to it
    anyway?", or "copy to it anyway?", as Emacs's `rename-file`/`copy-file` with
    `ok-if-already-exists` 1 ask). A file another buffer visits, and the file itself, are
    refused: edom keeps one buffer per file (FILES-0001).
  - **Unsaved changes stay in the buffer.** Moving renames the file on disk as it is and the
    buffer, still modified, visits the new path; the next save writes there. Copying copies
    the file on disk, not the buffer, and visits the copy. This is what the owner's Emacs
    does; saving first or asking was the alternative, rejected because it writes edits the
    owner has not chosen to write.
  - **What follows a move** is done in `Editor::files_moved`, so dired's `R` and embark's
    rename get it too: the buffer's name, its saved undo history (the file under the history
    directory is rewritten for the new path, or dropped when the new path is a secret,
    UT-0002's deny list; an unmodified buffer's whole tree is written again), its language,
    its language server document (`didClose` under the old URI, `didOpen` under the new, with
    the new path's server), and the recent files. The session reads paths from the buffers,
    so it follows by itself.
  - **Deleting** asks `Really delete "~/…"?`, adding "and discard its unsaved changes" when the
    buffer has some, since they go with it. After the yes the file, its buffers (without a
    second question), its saved undo history and its recent-files entry go. Files go for
    good; there is no trash.
  - The questions are edom's yes-or-no prompts (FILES-0013), not Emacs's `y-or-n-p` for
    delete. Messages are Emacs's, with the path quoted: `File moved to "~/…"`,
    `File copied to "~/…"`, `Deleted "~/…"`. Every open dired buffer is listed again.
- **Not done:** a move across volumes (the rename fails; Emacs falls back to copy and
  delete). Saved undo histories of unvisited files inside a directory moved by dired stay
  under the old path.
- **This supersedes** the `SPC f R`, `SPC f D`, `SPC f C` line of FILES-0013's unmapped keys.

## FILES-0016 Files that change on disk: auto-revert and the questions before an edit and a save

- **Date:** 2026-11-20
- **Context:** the owner asked that buffers follow their files when something else edits or
  deletes them, as Emacs does. edom had no file watching: FILES-0005 said a save overwrote a
  file changed since it was read, and FILES-0014 listed detecting a change and auto-revert as
  not done. The model is the Emacs manual's "Reverting a Buffer", "Auto Revert" and
  "Protection against Simultaneous Editing".
- **What a file was** (`core/src/auto_revert.rs`): when a buffer's text is read from its file
  or written to it, the editor keeps a stamp of the file: its modification time in
  nanoseconds (`Metadata::modified_ns`, new; `modified` stays whole seconds for dired), its
  length, and for a file of at most 1 MiB (`HASH_LIMIT`) a hash of its bytes, taken from the
  bytes just read or written (a fast FxHash-style hash, eight bytes at a time: under 0.8 ms
  for 1 MiB in a debug build, `docs/design/measurements.md`). Each buffer
  keeps two: the file as the buffer's text is based on it (`visited`) and as it was last seen
  (`seen`).
- **The watcher** is a thread (`edom-auto-revert`), started once something is watched and the
  front end has given a waker. Every `auto-revert-interval` it `stat`s each watched file and
  reads one only when the stat differs from what was seen; it hands what it found to the
  editor through the waker, and `Editor::poll_background` applies it on the editor's thread.
  A finding is tagged with the edition of the stamp it was about, so one that a save or a
  revert overtook is dropped: edom's own saves are never taken for someone else's change.
  `Editor::auto_revert_check_now` does the same on the calling thread (the tests use it, with
  `MemFs`'s clock).
- **When the stat cannot tell** (a stamp taken within 2 s of the file's modification time,
  *racy* as git calls it: on a file system of whole seconds a second write in the same second
  keeps the stat), the watcher compares the hash of the bytes until the file's time is more
  than 2 s old; then the stamp is settled and only the stat is read. A file over 1 MiB has no
  hash: a change in the same tick with the same length is missed (on APFS, whose times are
  in nanoseconds, that needs two writes in the same clock tick). A changed stat whose bytes
  hash as before (a `touch`, a write of the same bytes, a file deleted and put back) is no
  change.
- **Why polling, not FSEvents or kqueue:** both need a new dependency (`notify`) or `unsafe`
  outside the three glue modules. A look at a hundred settled files took 0.2 ms in a debug
  build (`docs/design/measurements.md`), once a second, on a thread of its own.
  Polling also sees files on network volumes and files replaced by rename (most editors
  save that way), which a kqueue watch on the old inode would lose.
- **The interval:** 1 second (`DEFAULT_AUTO_REVERT_INTERVAL`; Emacs's default is 5, because
  there the check runs on the one thread and blocks it). At least 0.1 s. Getting the focus
  (`focus-in-hook`) also has the watcher look at once, so a file edited in another program
  is current when edom comes back to the front.
- **The modes, Emacs's names:** `global-auto-revert-mode`, a global mode, **on by default**
  (Emacs's is off; the owner asked for this behaviour), and `auto-revert-mode`, a buffer's,
  lighter ` ARev`, which reverts its buffer whatever the global mode says. Both are commands,
  settings and Lisp functions as every mode is (decision 0134): `(global-auto-revert-mode
  -1)` in an init file turns it off. The settings `auto-revert-interval` (seconds, a number)
  and `global-auto-revert-non-file-buffers` (Emacs's, off): when on, a directory buffer
  (dired) is listed again (`revert-buffer`, which the dired package answers) when its
  directory's stat changes, which is when an entry is made, removed or renamed; a file in it
  that only grows is not seen until something else lists the directory, as in Emacs.
- **An unmodified buffer whose file changed** is reverted by `revert-buffer`'s path
  (FILES-0010): only the part between the common prefix and suffix is replaced, as one
  transaction in the undo log, of the new source `disk` (`TxnSource::Disk`, protocol 19;
  `revert-buffer` itself is now `disk` too, where it was `native`). Undo goes back to the
  text before the revert. A place in the part kept (point, another window's point, a
  window's first line, which are marks in the buffer) stays at its text; a place in the part
  replaced keeps its line and column, as near as the new line allows (it kept its offset
  before). The major mode, the minor modes and every buffer-local value stay: a revert is an
  edit. The echo area says `Reverted buffer NAME`; a file that cannot be read as text (not
  UTF-8, over the size limit) leaves the buffer, says why, and marks it changed.
- **A modified buffer whose file changed** is left as it is, and the mode line says `changed
  on disk` (`mode-line-warning`; a click reverts). The first command of effect `reversible`
  run from a key or `M-x` in it waits for the answer to `NAME changed on disk; really edit
  the buffer? (y, n, r)`, read as the next key, as Emacs's
  `ask-user-about-supersession-threat` reads it: `y` runs the command held back and the
  buffer is not asked about that change again, `n` (and `C-g`) does not run it ("File changed
  on disk"), `r` runs `revert-buffer` (the unsaved changes are one undo away), any other key
  asks again. Commands that only move, and commands run by other commands or by Lisp, are
  not held; a command declared `reversible` that edits nothing still asks, and one declared
  `local` that edits does not (the effect class is the only thing known before a command
  runs). A buffer whose unsaved changes are all undone is reverted at the next poll, as
  Emacs's next check would.
- **Saving over a file changed since it was visited or saved** asks `NAME has changed since
  visited or saved. Save anyway? (yes or no)` (Emacs's question, edom's yes-or-no prompt,
  FILES-0013); yes writes. The save looks itself (one `stat`, and for a small file with a
  racy or differing stamp one read), so it asks whether or not the watcher saw the change,
  and whether or not auto-revert is on. `y` to the edit question does not stop it, as in
  Emacs.
- **A deleted file** leaves its buffer as it is; the mode line says `deleted`
  (`mode-line-error`; a click saves), edits are not asked about, and the next save writes the
  file again even when the buffer is unmodified (the visit's `on_disk` is cleared, FILES-0001).
  A file that comes back is a file that changed.
- **The undo history kept for a file** (UT-0002) is written again after a revert that changed
  the text, so that it describes the new text with the revert as its last step: visited
  again, the file gets its history back, and undo goes back past the revert. A history
  written for the old text no longer fits the file (its hash is checked) and is not used, as
  before, so a stale history never applies to new text.
- **Left alone:** a buffer that visits no file (pages, terminals, PDFs, help, `*scratch*`),
  a buffer showing a rendered page, and a buffer a package watches itself, which a package
  says with the new service `WatchesFile` (`PACKAGE_API_VERSION` 22): helia's synced notes
  (HEL-0014), whose replica writes their files and brings other devices' changes in; no
  question before editing or saving those either. A replica's write (`Editor::after_save`)
  restamps the file, so a buffer a replica saved and that later leaves sync mode is in step.
- **Files moved by edom** (FILES-0015, dired's `R`) keep their stamps: a rename keeps the
  modification time, and the watcher looks at the new path.
- **Not done:** the other Emacs options (`auto-revert-verbose`, `auto-revert-use-notify`,
  `global-auto-revert-ignore-modes`, `auto-revert-tail-mode`, `revert-without-query`); file
  locks (`.#name` links, Emacs's interlocking) and `C-x C-q`'s read-only for a file that
  changed; a question before an edit for buffers no mode watches (Emacs `stat`s at the first
  change of an unmodified buffer; here the first edit asks only after the watcher saw the
  change, and the save always looks); `r`'s revert discards the changes without asking
  (they are one undo away).
- **`:wq`, `:x` and `:wqall`** do not quit while the save's question is open; `:wall` stops
  at the first buffer that asks.
- **This supersedes** FILES-0005's "Not detected" and the first item of FILES-0014's second
  line.
- **Tested:** `core/tests/auto_revert.rs` (revert and undo, point and a window's first line,
  the edit question's three answers, the save question, deleted and returning files, edom's
  own save in the same tick, a touch, the modes and settings, buffers that visit no file,
  the undo history, dired, the watcher thread with a waker), `core/tests/files.rs` (revert's
  source and point), `packages/helia/tests/helia.rs` (a synced buffer is the replica's), the
  units in `core/src/auto_revert.rs`.

## FILES-0017 The session, the bookmarks and the grants are not lost to a bad save or a bad load

- **Date:** 2026-11-20
- **Context:** the round-3 audit's data-safety notes: a session file that could not be read
  was replaced by the next save; files that could not be restored (a volume not mounted)
  dropped out of the next save, so one start without the volume emptied the session; a
  buffer without a file over 256 KiB came back empty without a word; a panic in a
  buffer's restore ended the start; writes were atomic, but there were no backups.
- **Decision:**
  - **A session that fails to load is never saved over.** One read and not understood (not
    UTF-8, not a session) is moved aside as `session.sexp.broken-<seconds>`
    (`fs::move_aside_broken`), said, and this run's session takes the name; one that could
    not be read at all (a directory, no permission, too large) stays where it is and this
    run's session is not saved (`SessionLoad::keep_file`). A newer version's file is left
    alone, as before. Bookmarks already kept an unreadable file (`keep_file`).
  - **Backups.** Before the session, the bookmarks or the grants are written over, what was
    there is copied to `<file>.bak.1`, the older ones moving to `.bak.2` and `.bak.3`
    (`fs::keep_backups`, `FileAccess::write_private_kept`): at the first write of a run, at
    the first in an hour after that, and whenever the new file is less than half the old one
    (of 4 KiB or more). Not at every write: the session is saved after each second of
    idleness, and three backups of the last three seconds keep nothing.
  - **One buffer cannot stop a restore.** Each buffer is restored inside `catch_unwind`; one
    that panics is said ("an internal error (logged)") and skipped.
  - **What was not restored stays in the session.** A buffer that panicked, a file or
    directory whose own directory is missing too (a volume not mounted, a disk not
    attached) or that could not be read, a text buffer that could not be made: kept as it
    was (`SessionState::kept`) and written back by every save of the run, in its workspace,
    unless a buffer visits that file again. A file deleted from a directory that is still
    there, a page whose address is not one, a file already visited: dropped, as before.
    `session-forget-unrestored` lets them go.
  - **The quit says what a session cannot keep.** `save-buffers-kill-terminal` and
    `restart-edom` ask in one question about unsaved files and about buffers without a file
    over 256 KiB ("*scratch* is over 256 KiB and comes back empty; quit anyway?").
- **Alternatives:** a backup at every write (three backups of the last three seconds); one
  file per buffer's text so that big scratch buffers are kept (more files to keep in step;
  the owner asked for a warning); dropping what could not be restored, as before (one start
  with a volume away emptied the session).
- **Tested:** `core/src/fs.rs` (backups, moved aside), `core/tests/data_safety.rs` (a panic
  injected into a buffer's restore, a volume not mounted, a broken session, the quit's
  question, `save-buffers-restart-edom`), `shell/src/session.rs`.

## FILES-0018 Auto-saving, by Emacs's names

- **Date:** 2026-11-20
- **Context:** a crash lost every unsaved change: edom had no auto-save.
- **Decision** (`core/src/auto_save.rs`), the manual's "Auto-Saving: Protection Against
  Disasters":
  - `auto-save-default` (#t), `auto-save-interval` (300 keys) and `auto-save-timeout` (30 s
    without input): a buffer that visits a file and has changes not saved to it is
    auto-saved after either. `do-auto-save` does it now.
  - **Where:** `~/Library/Application Support/edom/auto-save/#!path!to!file#` (the path with
    `!` doubled and `/` made `!`, as Emacs's `auto-save-file-name-transforms` does with
    `uniquify`), mode 0600. Not beside the file: a project's directory gets no `#file#`, and
    a file on a read-only volume is auto-saved too. Only a run with the user's data
    directory auto-saves (not tests, benches or scripted runs).
  - **Off the editor's thread:** the editor hands a clone of the buffer's rope (which shares
    its text) to the thread `edom-auto-save`, which writes the newest text of each file of
    what piled up.
  - **Removed** when the buffer is saved (its own and an earlier run's), and this run's when
    it is reverted from its file or killed. An earlier run's that was not recovered stays.
  - **Recovery:** after the session is restored the start looks for auto-save files newer
    than their files (or whose files are gone) and says so. `recover-file` (a file, the
    candidates those found), `recover-this-file` and `recover-session` (one, or `all`)
    replace the buffer's text with the auto-save data as one edit: undo takes it back, and
    the buffer is modified until it is saved.
  - Auto-save goes on while saving is paused after a caught panic (SHELL-0002): it writes
    only its own files.
- **Alternatives:** Emacs's `auto-save-list` session files (the session file already names
  the buffers); `#file#` beside each file (litters projects and version control); writing
  on the editor's thread (a large buffer would hold up input).
- **Tested:** `core/src/auto_save.rs` (names), `core/tests/data_safety.rs` (written after the
  timeout off the thread, not again unchanged, found newer at the next start, recovered and
  undone, removed on save, off with `auto-save-default` nil).

## FILES-0019 Reads that cannot block, and undo histories written off the editor's thread

- **Date:** 2026-11-20
- **Context:** the round-3 audit (M6, M7): `RealFs::read` opened before it looked, so a FIFO
  put where a file was blocked the editor's thread in `open`; an auto-revert after an undo
  read the file on the editor's thread; every save and every auto-revert rewrote the file's
  undo history there, and a history over 16 MiB deleted the file.
- **Decision:**
  - `RealFs::read` opens with `O_NONBLOCK | O_CLOEXEC | O_NOCTTY`
    (`edom_terminal::open_for_reading`, rustix's safe `openat` and `fcntl`), looks at what
    it opened, and refuses what is not a regular file (`NotAFile`); a regular file is made
    blocking again for the read.
  - A buffer whose file changed while it had unsaved changes, and has none now, is no longer
    read again on the editor's thread: the watcher is asked to read it at once
    (`Tracked::reread`) and the revert follows its report. `auto_revert_check_now` (tests, a
    host that wants it now) still reads on the caller's thread.
  - Undo histories are written by the thread `edom-undo-history` in the owner's run
    (`Editor::set_undo_history_writer`): a save takes the history on the editor's thread and
    hands it over; histories that pile up for one file are written once, the newest. The
    quit waits for it (`undo_history_flush`). Tests write on the caller's thread.
  - A history over 16 MiB loses its oldest steps (`History::trimmed`: the state that many
    steps from the root becomes the root, and what does not descend from it goes) until it
    fits, rather than the whole file.
- **Tested:** `core/src/fs.rs` (a FIFO refused at once), `core/src/undo_history.rs`
  (trimming keeps a history that fits the text), `core/tests/auto_revert.rs`.

## FILES-0020 Saves written off the editor's thread

- **Date:** 2026-11-20
- **Context:** a save flushed the temporary file and the directory to the disk
  (`F_FULLFSYNC`) on the editor's thread: 15 ms for a 260 KB file with 5,000 undo steps on
  a loaded M1 Pro, 35 to 60 ms in the study; keys typed meanwhile waited.
- **Decision:** in a run with a session, `save-buffer`, `:w` and `:wall` hand the buffer's
  rope (shared, not copied) to the thread `edom-save` (`core/src/saving.rs`), after the
  checks that are quick: a regular file, not write-protected, the question of a file
  changed on disk. The echo area says "Saving file NAME...". The buffer is saved when the
  file is: its modified flag clears as of the text that was written, and then "Wrote",
  the undo history (FILES-0019; skipped when the buffer was edited meanwhile, the next save
  writes it) and the packages' after-save work follow, applied in `poll_background`.
  While a buffer's save is being written the watcher's reports about its file are set
  aside and a second save does not ask whether to write over it; the save's own stamp of
  the file comes with its report. Saves are written in the order made. A write on the
  editor's thread (`write-file`, `:w FILE`, the programmatic `save_buffer` that packages,
  Agda and the edit server use, save-all at a restart) waits for the saves being written
  first, and so do the quit questions. Without a session (tests, scripts) every save is
  written on the caller's thread, as before.
- **Alternatives:** writing without flushing (a power loss could leave an empty file);
  background saves for every caller (Agda and `edom-edit`'s client read the file at once).

## FILES-0021 The auto-save settings read numbers as Emacs's do

- **Date:** 2026-11-21
- **Context:** `auto-save-interval` and `auto-save-timeout` were declared numbers but read only
  integers, and used 300 and 30 silently for anything else, so `(setopt auto-save-timeout
  "0.5")` was taken and ignored, while `auto-revert-interval` took the same string.
- **Decision:** `auto-save-interval` counts keys and is an integer setting, as in Emacs; a
  decimal is refused when it is set. `auto-save-timeout` is a number of seconds read as
  `auto-revert-interval` is: an integer, or a decimal kept as a string. 0 or less turns either
  trigger off, as before.
- **Alternatives:** rounding a decimal key count (Emacs refuses it too); keeping the silent
  default (a setting that is taken and ignored is the worst outcome).

## FILES-0022 The racy window is judged by the file system's clock

- **Date:** 2026-11-21
- **Context:** FILES-0016's racy stamps settle once the file's modification time is 2 s old by
  the file system's clock. A remote file system may stamp files by its server's clock.
- **Decision:** keep the one clock. A modification time in the future counts as racy, so a
  server ahead of this machine only makes the watcher hash longer. A server more than 2 s behind
  makes a stamp settle early, and a change of the same length within one tick of the stat is
  then missed until the next change; that is accepted, as Emacs keeps no racy check at all.
- **Alternatives:** measuring the skew by writing a probe file on each volume (a write the
  owner did not ask for); hashing every small file at every look (more reads for every file).

## FILES-0023 Packages name unsaved work; a save that may not ask fails

- **Date:** 2026-11-22
- **Context:** a commit message being written is lost by `kill-buffer` and by quitting, since
  the core asks only about modified buffers that visit a file (vc D20). wgrep's write-back
  called `save_buffer`, which returns `Ok` after only opening the changed-on-disk question
  (wgrep D3).
- **Decision:** a per-buffer flag, `Editor::set_buffer_unsaved_work` (`Ed::` too), makes a
  modified buffer without a file count as one with a file for `kill-buffer`,
  `workspace-close`, restoring the session and the question before quitting
  (spec/core/files.md#R83). The flag goes with the buffer. "Modified" is the buffer's own
  saved state, so a package that wants "changed since I opened it" gets it for free. A second
  entry point, `save_buffer_unasked`, fails with `NAME has changed since visited or saved`
  where `save_buffer` would ask (R82); `save_buffer` keeps its behaviour for the commands.
- **Alternatives:** a service packages provide that the core asks at kill and quit (more
  calls, and every package must answer for every buffer); a `Result` with "asked" in it from
  `save_buffer` (every caller changes).

## FILES-0024 Long names get short temporary names; backups are linked in

- **Date:** 2026-11-22
- **Context:** `.NAME.edom-PID-N.tmp` passes 255 bytes for a name of about 230, so such a file
  is visited and never saved (D14); a backup was copied in place, unflushed (session D11).
- **Decision:** `temp_name` cuts NAME at a character boundary and adds a 64-bit hash of the
  whole name when the temporary name would be too long; saves and auto-saves share it. A
  backup is written to such a temporary file, flushed, and linked in with `hard_link`, which
  fails if the name is taken and never follows a link there, then the temporary name goes.
- **Alternatives:** refusing to visit such files (Emacs saves them); `rename` (replaces a
  name that appeared meanwhile, which `copy_file` must not).

## FILES-0025 Saves that never hang, keep what a file carries, and copy where links fail

- **Date:** 2026-11-22
- **Context:** the third hardening pass (`spec/core/files.md` D21, D23, D26) found every
  wait for the save writer unbounded (one save to a network volume that stopped answering
  froze the editor and the quit question), saves dropping Finder tags and splitting hard
  links, and copies failing on exFAT drives.
- **Decision:** a wait for saves gives up after 2 s (`SAVE_WAIT_LIMIT`): the operation that
  waited fails with `A save of P is still being written`, `Saving NAME is stuck on VOLUME`
  is said, and the quit names the stuck saves and still asks. A save stuck past the limit
  is left to its thread; later saves of other buffers get a new thread, and a second save of
  the stuck buffer is refused rather than race it. A save that renames gives its temporary
  file the old file's extended attributes and group first (`FileSystem::copy_metadata`,
  through `listxattr`/`getxattr`/`setxattr` in the POSIX glue module). A file with more than
  one hard link is written in place, after its old content is kept in a flushed copy beside
  it that goes once the write is flushed: Emacs's `backup-by-copying-when-linked`. edom's
  own files are always replaced, never written through (a planted hard link must not
  receive them). Where `hard_link` fails for want of links, a copy is made `O_EXCL` and
  written. ACLs and BSD flags are not copied yet.
- **Alternatives:** one writer thread per volume (needs the volume of every path, and a
  stuck volume still holds its own saves); asking before saving a linked file (spec R88
  allows it; Emacs's default writes in place); `renamex_np(RENAME_EXCL)` for the fallback
  (more glue for what `O_EXCL` gives).
- **Tested:** `core/src/saving.rs::tests::a_save_that_does_not_finish_holds_up_neither_a_wait_nor_other_files`,
  `core/src/fs.rs::tests::a_save_keeps_hard_links_and_extended_attributes`,
  `core/src/fs.rs::tests::the_copy_without_links_never_replaces_what_is_at_the_name`.

## FILES-0026 A file is copied to the clipboard as a file: `copy-file-to-clipboard`

- **Date:** 2027-01-01
- **Context:** the owner wants the Finder's Copy: the file itself on the clipboard, to paste
  in the Finder, a mail or a chat. edom copied only text (a buffer's, or a path).
- **Decision:** `copy-file-to-clipboard` (`SPC f Y`, beside `SPC f y` for the path) writes the
  file's URL to the pasteboard (`NSURL` through `writeObjects:`). In dired the same keys copy
  the marked files: dired remaps the command to `dired-copy-files-to-clipboard`, so there is
  one key to know. Packages reach it through `Ed::copy_files_to_clipboard`. The kill ring is
  not touched, so `p` still puts the last kill. Only the owner's commands may
  (spec/input/emacs-editing.md#R98).
- **Alternatives:** the file's name as text beside it, as the Finder adds (an application that
  takes both may paste the name); putting the path on the kill ring too (`SPC f y` does).
  Pasting files copied in the Finder into dired is not done.
