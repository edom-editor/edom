# Decisions: directory buffers (dired)

Same format as `../decisions.md`. The model is the owner's configuration: `keybinds.el` binds
`SPC d` to `dired-jump`; `evil.el` runs `evil-collection-init` for `dired`; `utils.el` sets
`dired-use-ls-dired nil` (macOS `ls`). Nothing else about dired is configured: no dired-x
settings, no wdired keys, no listing switches, so the stock `-al` listing. The keys below are
from `evil-collection-dired.el` (evil-collection 20250331) as installed.

## DIRED-0001 A directory buffer is a read-only view kept by the editor

*Revised by DIRED-0004 (link counts, owner, group and time are listed) and by the code since:
after an operation every dired buffer is refreshed, not only those of the directories it
touched. Revised by DIRED-0006: a large directory's first entries are the first by name.*

- **Date:** 2026-11-15
- **Decision:** A dired buffer is a text buffer whose text the editor writes from what it
  knows of the directory: the path, the entries (name, kind, size, permission bits) and the
  marks. Writing it is not a transaction, like loading a file (FILES-0001): the text is a view
  of the file system, and the file system is not in the undo log. The buffer is read-only, so
  no edit can mix with the view. One buffer per directory, named after the directory as Emacs
  names it (`src`; when another buffer has that name, `src<proj>` after the parent
  directory); visiting the same directory again goes to that buffer.
- **The listing** is `ls -al`'s columns that edom can fill without the C library: the mark
  column, the permission string, the size in bytes and the name, with a header line naming the
  directory and `.` and `..` first, the rest sorted by name as `ls` does in the C locale.
  Directories end in no slash (as `-al` writes them). Left out: link counts, owner, group and
  modification time (the first three need `getpwuid` and friends, the last a time zone; both
  mean unsafe calls, which the core does not make). Point is kept on the file name as
  `dired-next-line` does.
- **Marks** are the editor's state, shown in the first column (`*` marked, `D` flagged for
  deletion) and redrawn on the line that changed. They are not undoable; dired's own `u` is
  unmark, as evil-collection binds it.
- **Refresh** (`g r`) reads the directory again and keeps the marks of entries still there
  and point on the same name. After every file operation the listings of the directories it
  touched are refreshed.
- **Session:** a dired buffer is saved as `(directory "/path")` and restored by listing the
  directory again. Marks are not kept.
- **Alternatives:** a rendered element tree (a list of elements per entry): the projection
  would give the same text, at the cost of building and styling elements, and the buffer
  would be no easier to search; text in a buffer that is edited through transactions
  (marks would be undoable, but then a refresh would have to be one too, and undo would
  bring back a listing of files that are gone).

## DIRED-0002 The keys are evil-collection's, in a layer the dired buffer brings

- **Date:** 2026-11-15
- **Decision:** The layers `dired`, `dired/normal` and `dired/emacs` are consulted wherever the
  focus is in a dired buffer (the same mechanism as `terminal` and `page`, at
  `NODE_PRECEDENCE`, above evil's state layers and above the leader, so they must leave the
  leader's keys alone).
  In normal state: `j` `k` (next and previous entry), `RET` and `g f` (open), `-` and `^` (up,
  point on the directory come from), `m` (mark), `u` (unmark), `U` (unmark all), `t` (toggle
  marks), `d` (flag for deletion), `x` (delete the flagged), `D` (delete the marked, or the
  entry at point), `R` (rename or move), `C` (copy), `+` (create a directory), `g r`
  (refresh), `Y` (copy the names), `q` (quit window: show the buffer shown before). With evil
  off the stock Emacs keys of dired mode: `n` `p` `SPC` `DEL` `C-n` `C-p`, `RET` `f` `e`, `^`,
  `m`, `u`, `U`, `t`, `d`, `x`, `D`, `R`, `C`, `+`, `w` (copy the names), `g`, `q`. The
  listing ends with a newline, as Emacs's does (changed by DIRED-0004; it used to end without
  one so that `G` would land on the last entry). evil's `G` (`goto-char (point-max)`) then
  lands on the empty line after the last entry, as it does on dired's listing in Emacs.
- **The leader still wins.** The owner's `SPC` leader is in general's override map, so
  `SPC d` and every other leader key work in dired in Emacs; evil-collection's `SPC`
  (next line) never runs there. The dired layers bind no `SPC`, and nothing else the
  override map has (`C-h/j/k/l`).
- **Opening:** `dired-jump` (`SPC d`, `C-x C-j`) opens the directory of the current buffer's
  file with point on that file; from a dired buffer it goes up. `dired` (`C-x d`) asks for a
  directory. `find-file` on a directory opens it in dired, as in Emacs, instead of refusing.
- **Not done:** wdired (`i`, editing names in the buffer), `%` regexp marks, `*` mark
  commands, sorting (`o`), hiding details (`(`), inserted subdirectories (`I`), shell
  commands (`!`, `&`), `S`/`H` links, `M`/`O`/`T` chmod, chown, touch, `Z` compress,
  `=` diff, the `C-t` image commands, `J` goto file, opening in another window (`g O`).

## DIRED-0003 File operations are external commands through the file access, asked first when destructive

- **Date:** 2026-11-15
- **Decision:** Deleting, renaming, copying and creating directories go through the editor's
  `FileAccess` like every other file access (invariant 4: where the capability check goes),
  and the commands are declared `external`. The file system interface gains the primitives
  they need: `create_dir`, `remove_dir` (empty directories), `copy_file`, and
  `is_symlink` (to remove a link instead of what it points to); each has a default that
  refuses, so another implementation still compiles and says it cannot.
- **Asked first,** in the minibuffer with the `yes or no` prompt the editor already uses
  (dired's `dired-deletion-confirmer` is `yes-or-no-p`): every deletion (`Delete foo? `,
  `Delete 3 files? `), a deletion that recurses into a directory (`Recursively delete dir? `
  in the same question, as `dired-recursive-deletes` `top` asks), and a rename or copy that
  would replace an existing file (`File bar exists; overwrite? `). Creating a directory and
  renaming or copying onto a free name do not ask. A recursive delete removes links, never
  what they point to.
- **Rename and copy** read the target with completion of paths, starting at the dired
  buffer's directory, as `dired-dwim-target` nil does. Several marked entries go into a
  directory; one entry may be given a new name. A directory is copied recursively
  (`dired-recursive-copies` `top`; it asks in Emacs, here it is not destructive, so it does
  not). A buffer visiting a renamed file follows it to its new path, as dired does.
- **Errors** stop the operation at the entry that failed and are reported; what was done
  before it stays done, as in dired. *Revised by DIRED-0006 for deletion, which goes on.* Nothing is undoable. A buffer visiting a deleted file
  stays (dired asks whether to kill it; not done).
- **Alternatives:** a trash directory (`delete-by-moving-to-trash` is nil in the owner's
  configuration, so deletion is for real).

## DIRED-0004 Link count, owner, group and time, in ls-lisp's long format

- **Date:** 2026-11-15
- **Context:** DIRED-0001 left out link counts, owner, group and modification time because
  they need the C library. The owner asked for them, "like his `ls -l` style", and said that
  `dired-use-ls-dired nil` means Emacs's own ls-lisp format.
- **Decision:** each entry's line is ls-lisp's long format for `-al` with its default
  verbosity outside Windows (`(links uid gid modes)`), as `ls-lisp-format` writes it: the
  mark column, the permission string, the link count right-aligned in 3 (`%3d`, written
  straight after the permissions), the owner and the group each left-aligned to the longest
  of the listing, the size right-aligned to the longest, the modification time, the name.
  `  drwxr-xr-x  2 me staff  0 11-14 21:13 .`
- **Times** follow `ls-lisp-format-time`: a time no more than half a Gregorian year
  (15,778,476 s) in the past shows its time of day, any other its year. The style follows the
  locale as ls-lisp reads it, the first of `LC_ALL`, `LC_TIME` and `LANG` that is set: in C
  or POSIX the traditional `Nov 14 21:13` and `Apr 28  2023`, in any other locale (the usual
  case, `en_US.UTF-8`) the ISO-style `11-14 21:13` and `2023-04-28 ` that line up in every
  language. A time that cannot be had is `Unk  0  0000`, as ls-lisp writes it. "Now" is the
  editor's clock.
- **Where the values come from:** `Metadata` gains `links`, `uid`, `gid` and `modified`,
  filled by `RealFs` from std's `MetadataExt` (safe). Names of users and groups go through
  the file system interface (`FileSystem::user_name`, `group_name`; a file system that does
  not say knows none, and the id is shown, as ls-lisp does when there is no name); `RealFs`
  asks `getpwuid_r` and `getgrgid_r`. Local time is `localtime_r`. These three C calls are in
  `terminal/src/sys.rs`, one of the three modules allowed `unsafe`, next to the
  `getpwuid_r` of `login_shell`, each block with its SAFETY comment, exposed as the safe
  `edom_terminal::user_name`, `group_name` and `local_time`. No new dependency. Each owner
  and group is looked up once per listing. `MemFs` reports user `me` (501), group `staff`
  (20), and one modification time for every node (`MemFs::set_modified`); tests fix the time
  zone and style with `Editor::set_dired_time_format`.
- **The listing ends with a newline**, as Emacs's does (the dired agent's open question).
  Point is put on the name of each line by that line's own name column, since a link count
  over 999 or a time that cannot be written shifts it.
- **A finding, for the owner:** on macOS `ls-lisp-use-insert-directory-program` is t by
  default, so stock Emacs there lists with the system's `ls -al` (BSD format: `@` for
  extended attributes, two spaces between owner and group, `Nov 14 21:13` times), and
  `dired-use-ls-dired nil` only stops it passing `--dired`. ls-lisp is what Emacs uses when
  that variable is nil. Done as asked (ls-lisp); switching to the BSD look would be a change
  to `Listing::text` only.
- **Not done:** the `total used in directory … available …` line (needs the free space of
  the volume), ` -> target` after a link, the link's own attributes (the listing follows
  links, as before).

## DIRED-0005 dired is a package

- **Date:** 2026-11-18
- **Context:** Decision 0039's plan, step 2: features leave the core as packages over the
  package API (`edom-api`, decision 0041).
- **Decision:** `core/src/dired.rs` is now `packages/dired` (crate `edom-dired`, package
  `dired`, enabled by default, registered by every session through `edom-packages`); its
  tests are `packages/dired/tests/dired.rs`. Command names, keys, layers and behaviour are
  unchanged. The core knows directory buffers only through four hooks: `OpenDirectory`
  (find-file and `open_file` on a directory, the vc views' `RET` on one, a session's
  directory buffer: `Editor::open_directory`), `Directory` (the directory a buffer shows,
  for `default-directory`, the session, `:w`'s check and the buffer's icon:
  `Editor::directory_shown`), `Revert` (`revert-buffer`) and `FilesChanged` (`move-this-file`
  and the like: `Editor::files_changed`). Its state (the listings, the time format) is
  package state. `quit-window`, which dired's `q` runs and the vc and helia views call,
  moved into the core's window commands, bound by no global key, so it stays when dired is
  disabled.
- **With dired disabled:** a directory given to find-file is refused ("... is a directory,
  and no package shows directories") and a session's directory buffer does not come back.
- **Alternatives:** keeping `quit-window` in the package (helia and vc would lose a command
  they bind or call); a generic "view" hook with a kind (premature with one user).

## DIRED-0006 Deletion goes on past a failure; a large directory is cut by name

- **Date:** 2026-11-21
- **Context:** Deleting stopped at the first entry that could not be removed and said only
  that entry's error, though Emacs's dired (`dired-internal-do-deletions`) goes on and says
  `N of M deletions failed`. A directory of more than 100 000 entries was cut at the first
  100 000 the file system listed, then sorted, so which names were shown depended on the
  file system's order.
- **Decision:** deletion tries every target and then, if any failed, fails with
  `file-error` `N of M deletion(s) failed: FIRST ERROR`; the others are deleted and the
  buffers refreshed. The listing is the first 100 000 names by byte order: the file access
  has `list_first_by_name`, which `RealFs` does keeping at most that many names at once
  (a heap), and other file systems by the trait's default (read all, sort, cut).
- **Alternatives:** keep stopping at the first failure (the old rule, not Emacs's); read
  every name and sort (unbounded memory for a huge directory); keep the file system's
  order (not what the note says).
