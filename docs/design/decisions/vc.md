# Decisions: version control (jj and git porcelains)

Same format as `../decisions.md`. This is row 7 of `../../notes/porting.md`. The models are the owner's
configuration (`keybinds.el`: `SPC g g` magit-status, `SPC g j` majutsu, `C-n`/`C-p` running
what the mode binds on `C-j`/`C-k`; `packages.el`: majutsu-evil with `TAB`, `z o` `z c` `z a`
`z R` `z M` added, `f`/`F` fetch, `P` push, `i` his gitignore command, `A` agent-review;
`<escape>` buries magit's buffers; evil-collection for magit), majutsu 0.6 as installed
(`majutsu-evil.el`, its manual) and magit 4.3. Behaviour was read there; no code was taken
from either (both are GPL). `../../notes/package-survey.md` sizes both and asks for one section tree and
one menu shared between them; that is what is here.

## VC-0001 A version control buffer is a view of sections the editor writes

- **Date:** 2026-11-15
- **Decision:** As DIRED-0001: a read-only text buffer whose text the editor writes, not as
  a transaction, from what jj or git printed. The text is made of sections
  (`core/src/vc/section.rs`), as magit-section's: a heading line, body lines, child sections.
  A folded section shows its heading with `…`. Each line knows its innermost section, so a
  command finds the thing at point (a change, a commit, a file, a hunk, a list of files) from
  point's line. Folds are kept by section key across refreshes; after a refresh point stays
  in the section it was in at the same distance from its heading.
- **One buffer per kind per repository** in a workspace, named `jj: proj`, `jj-diff: proj`,
  `magit: proj`, `magit-log: proj`, `magit-diff: proj`, `magit-revision: proj`. Showing
  another change reuses the diff buffer, as magit reuses its revision buffer.
- **Faces:** the core writes the text property `face` with a name (`diff-added`,
  `diff-removed`, `diff-hunk-heading`, `diff-file-heading`, `vc-section-heading`, `vc-dim`,
  `vc-hash`, `vc-bookmark`). The renderer had no colour per range; it now draws a line that
  carries such spans in runs, each clipped to its part of the row, in a colour from the
  theme (`petra::leaf::FaceColors`: green, red, purple, teal and a dim mix of background and
  foreground, darker on a light background). A value it does not know is drawn in the text
  colour, so a tree-sitter highlighter can add its own names to the same table. Lines without
  faces are drawn as before, from the line cache. `Buffer::set_prop_raw` writes them without
  a transaction.
- **Not kept in the session** (they are read from the repository; reopening is one key).
- **Alternatives:** overlays or ranges that move with edits (none exist; these buffers are
  not edited, so plain properties suffice); a rendered element tree (as for dired, more cost
  for the same text).

## VC-0002 jj and git run on worker threads through the process choke point, one job at a time per repository

- **Date:** 2026-11-15
- **Context:** Invariant 5. majutsu and magit run their programs synchronously; a `jj log`
  takes tens of milliseconds and a push seconds.
- **Decision:** A job is a list of programs (`Step`) run in order on a thread of its own
  through `ProcessAccess::spawn` (the existing run-and-read API, unchanged), reading each
  output to the end. A failure ends the job with what the program wrote to standard error on
  one line, unless the step may fail (`git log @{upstream}..` without an upstream). The
  answer comes back through the background waker and `Editor::poll_background`
  (`vc_poll`), where a closure applies it on the editor's thread. Jobs in one repository run
  one at a time in the order asked (jj snapshots the working copy, so two at once could
  race); a refresh already queued for a buffer is not queued twice. `Editor::vc_busy` tells
  tests when everything has answered.
- **Environment:** `JJ_EDITOR=true` and `GIT_EDITOR=true` (a program that wants an editor
  takes what it proposes: `jj squash` keeps both descriptions, `jj split` keeps the
  description for both halves), `GIT_TERMINAL_PROMPT=0` (no password prompt to hang on),
  `--no-pager --color never` for jj, `--no-pager -c core.quotePath=false -c color.ui=false`
  for git. Descriptions and messages are always passed with `-m`. `Editor::set_vc_env` adds
  variables (the tests use it for `JJ_CONFIG` and `GIT_CONFIG_GLOBAL`).
- **An ssh that asks for a passphrase** on `/dev/tty` when the editor was started from a
  terminal: handled since PROC-0006 (`docs/design/decisions/process.md`); every child without a pty has
  no controlling terminal, so the prompt fails at once.
- **After a command that changes the repository** every view of that repository is read
  again, and every unmodified buffer visiting a file under it whose file now says something
  else is reverted (`revert-buffer`, one undo step), as magit-auto-revert-mode does. A buffer
  whose file is gone is left as it is.

## VC-0003 jj is read through templates: fields separated by the unit separator, strings by `json()`

- **Date:** 2026-11-15
- **Decision:** The log is `jj log -T` with jj's graph and, after a unit separator (0x1F),
  one record per change: short and full change id, the shortest unique prefix, short and
  full commit id, local bookmarks, remote bookmarks and their remotes, flags (`@` working
  copy, empty, conflict, immutable, root, divergent), author, age, the description's first
  line. Lists and free text are written by jj's `json()`, so no description can contain a
  separator; `vc/jj.rs` decodes JSON strings and lists of strings. A line
  with no separator is graph only. Diffs are `jj diff --git` and parsed with git's
  (`vc/diff.rs`), so jj's and git's diffs are one code path.
- **Why not `json(self)` per change:** it lacks bookmarks, flags and the shortest prefix,
  and a whole-JSON reader would need a JSON parser in the core (serde_json is not a
  dependency of the core; adding it was not asked about). The coordinator's note to use JSON
  is met where it matters: every field that can hold arbitrary text is JSON.
- **Commands name a change by its full change id**, or by its commit id when the change is
  divergent.
- **Changed (2026-11-15):** serde_json is now a dependency of the core (LSP-0009), and the
  `json()` fields are read with it (the first value of the field, the rest left alone, as the
  small reader did); the hand-written reader is gone. The templates stay as they are:
  `json(self)` still lacks bookmarks, flags and the shortest prefix, so it would not make
  them simpler.

## VC-0004 The jj log buffer, its keys, and menus as prefix keys on the which-key panel

- **Date:** 2026-11-15
- **The buffer** (`SPC g j`, `jj-log`): `Last operation: …` (what `u` would undo), `Log` with
  each change as a section (graph, id with its unique prefix coloured, bookmarks, `(empty)`,
  description, then commit id, author and age dimmed; graph-only lines are not stops for the
  motions), and `Working copy changes (n files, +a -r)` with a section per file, folded, and
  its hunks. majutsu shows `jj status` there; a section per file with hunks is what the
  owner's `TAB` habit asks for. Point starts on `@`.
- **Keys (normal state, layers `vc/normal` and `jj/normal`):** `C-n`/`C-p` and `g j`/`g k`
  sections, `]`/`[` siblings, `TAB` `z a` `z o` `z c` `z R` `z M` folding, `RET` visit (a
  change: its diff buffer; a file or hunk line: the file at that line), `g r` refresh, `q`
  and `ESC` quit (leave a pending operation first), `d`/`D` diff, `.` go to `@`, `c`
  describe, `C` commit, `o`/`O` new on the change, `A` new after, `I` new before, `e` edit,
  `s` squash, `r s`/`r r`/`r b` rebase `-s`/`-r`/`-b`, `S` split, `x` abandon, `u` undo,
  `C-r` redo, `b s`/`b c`/`b m`/`b d` bookmark set, create, move (backwards allowed), delete,
  `P p` push, `f f` and `F f` fetch, `i` ignore. With evil off, `vc/emacs` and `jj/emacs`:
  `n`/`p`, `M-n`/`M-p`, `TAB`, `RET`, `g`, `q`, and the same letters except `k` abandon,
  `B` new before, `C-/` undo, `C-?` redo.
- **Transients are prefix keys.** majutsu's rebase, bookmark, push and fetch transients
  become prefixes (`r`, `b`, `P`, `f`/`F`) whose continuations the which-key panel lists;
  majutsu's own action keys are kept as the second key (`P p`, `f f`). Options
  (`--tracked`, `--skip-emptied`, …) are not offered: a menu with arguments is the shared
  piece `../../notes/package-survey.md` asks for and is not built.
- **Destinations are picked in the log.** `r s` (or `r r`, `r b`) on a change, then point to
  the destination and `RET` (onto), `A` (insert after) or `I` (insert before); `q`/`ESC`
  leaves. `s` on a change, then `RET` on another squashes into it, `s` again into the
  parent. This is majutsu's selection reduced to one source and one destination.
- **Asked first** (yes or no): abandon, undo (naming the operation), bookmark delete. Not
  asked: push, as neither majutsu nor magit asks. Every command that runs jj is `external`;
  moving and folding are `local`.
- **Describe and commit** read the full description (`json(description)`), open
  `jj-describe: <id>` in insert state with `JJ:` comment lines; `C-c C-c` (or `Z Z` in normal
  state) runs `jj describe REV -m` (`jj commit -m`) with the text without comment lines and
  goes back; `C-c C-k` (`Z Q`) leaves. The buffer is ordinary text, so evil, undo and
  everything else work in it.
- **Split** takes the file at point, or reads files separated by spaces, and runs
  `jj split -r REV file:F …`: never without files, since jj's interactive diff editor would
  want a terminal.
- **Not done:** `[`/`]` to parent and child (bound to siblings instead), absorb, duplicate,
  restore, revert, metaedit, evolog, op log, annotate, workspaces, conflicts, the process
  buffer (`` ` ``), several sources at once, transient options, agent-review on `A` (its CLI
  is not driven here; `A` is new-after as in majutsu's log map, which wins over the owner's
  binding in log buffers), `SPC g J` dispatch.
- **Changed (2026-11-16):** the prefixes are menus with arguments (VC-0007, VC-0012); absorb,
  duplicate, restore, evolog, the op log, conflicts, the process buffer and dispatch are
  done. `s s` squashes into the parent and `s t` then `RET` into a change; `b m` no longer
  moves backwards (`b M` does).

## VC-0005 The git porcelain is small

- **Date:** 2026-11-15
- **Decision:** `magit-status` (`SPC g g`; magit's `C-x g` is edom's `browse-url` already, so it is left alone): `Head:` and `Merge:` lines from
  `git status --porcelain=v2 --branch -z`, `Untracked files`, `Unstaged changes` and
  `Staged changes` from `git diff` and `git diff --cached` with files folded and their
  hunks, then `Unpushed to <upstream>` or `Recent commits` (ten). Keys, `magit/normal` (and
  the same in `magit/emacs` except `k` for discard): `s` stage (hunk: `git apply --cached` of
  its patch, written to `<git dir>/EDOM_HUNK.patch` through the file access; file: `git add`;
  on a list heading, all of it), `u` unstage (`git apply --cached --reverse`, `git reset`,
  `git rm --cached` before the first commit), `S`/`U` all, `x` discard after a yes (unstaged
  file `git checkout --`, hunk `git apply --reverse`, staged hunk `--index`, untracked file
  deleted), `c c` commit and `c a` amend in a `COMMIT_EDITMSG` buffer with `#` comments,
  `P p`/`P u` push, `F p`/`F u` pull, `f f`/`f a` fetch, `l l` log with graph (RET shows a
  commit), `d d`/`d s`/`d u` diffs.
- **Not done:** blame (`../../notes/package-survey.md` lists it), stashes, branches, rebase, reset,
  cherry-pick, merge conflicts beyond listing, word refinement, staging a region of a hunk,
  forge.
- **Changed (2026-11-16):** all of those but word refinement and forge are done (VC-0008 to
  VC-0011). `c`, `P`, `F`, `f`, `l`, `d` open menus, so `c c`, `P p`, `F u`, `l l`, `d d` are
  the keys they were.

## VC-0006 Messages are written in insert state

- **Date:** 2026-11-15
- **Decision:** A description or commit message buffer starts in evil's insert state with
  point at the end of the text before the comments. Whether evil-collection does the same
  for `git-commit` buffers was not checked, nor the owner's habit; one line to change.

## VC-0007 Transient menus are data, shown in a buffer split below, with the keyboard to themselves

- **Date:** 2026-11-16
- **Context:** VC-0004 made majutsu's transients prefix keys and offered no arguments;
  `../../notes/package-survey.md` asks for one menu with arguments shared by both porcelains.
- **Decision:** `core/src/transient.rs`. A `Menu` is arguments and groups of suffixes. An
  argument is a switch (`-a` for `--all`) or an option (`=s` for `--strategy=`, which reads
  its value with completion when turned on). A suffix is a key and a command's name; a group
  may be shown only when a condition holds of the buffer the menu is for (a rebase in
  progress). `define_transient` makes the command that opens a menu. The open menu is a
  read-only buffer `*name*` in a window split below the one it is for (in that window when
  there is no room); while it is current, keys are looked up in its layer `transient` alone,
  as transient's keymap shadows everything (`describe-key` and which-key say what its keys
  do). An argument's key runs `transient-argument`, which toggles it and writes the panel
  again. A suffix's key closes the menu and its window and runs the command in the buffer
  the menu was for; the command reads `transient_args(menu)`, which are the menu's values
  then and its defaults otherwise (`M-x`). A suffix that is a menu opens in its place
  (`?` then `c`). `q`, `ESC` and `C-g` close it. Values are not kept between openings
  (magit keeps them only when saved); a menu can be opened with values of its own
  (`L` in the jj log starts with the log's revset).
- **Keys of menus:** magit's, with evil-collection's changes (`x` delete and `X` reset in
  the branch menu, `x` delete in the tag menu, `_` for revert); majutsu's with
  majutsu-evil's. Argument keys are typed one character at a time (`- k e`).
- **Alternatives:** the which-key panel with a mode for arguments (it lists keys of layers,
  not state; a front end would need to draw toggles); a popup at point (`popup.rs`, one
  column of candidates, no keys of its own); a minibuffer prompt per argument (not how
  transient is used).

## VC-0008 The rest of magit

- **Date:** 2026-11-16
- **Decision:** `core/src/vc/magit.rs`, menus in `menus.rs`. Branch (`b`: checkout with
  completion of branches, remote branches and tags, a remote branch getting a local one that
  tracks it; create, create and check out, spin-off, rename, reset, delete with a second
  question for an unmerged branch and `git push --delete` for a remote one), commit (`c`:
  commit, amend, extend, reword with `--only`, fixup and squash of the commit at point or one
  read, instant fixup and squash by `git rebase -i --autosquash` with
  `GIT_SEQUENCE_EDITOR=true`), push, pull and fetch to and from the push target, the upstream
  or elsewhere (a push with no upstream asks where and sets it), merge (and commit or abort
  one in progress with git's `MERGE_MSG`), rebase, stash (`z`; a `Stashes` list in the status
  buffer and a buffer of its own; `x` on a stash drops it, `a` applies it), tag,
  cherry-pick, revert, reset, the log menu and the log of a file (`SPC g l`, new). Every
  command that asks for a revision offers the commit at point first.
- **The status buffer** now also reads `git for-each-ref` (branches, remote branches, tags,
  the upstream and push target of the branch checked out), `git stash list` and `git remote`,
  and shows what is in progress (`Rebasing` with the rest of the list, `Merging`,
  `Cherry-picking`, `Reverting`) with its keys, read from the git directory's files.
- **The commit message buffer** opens at once (so what is typed next goes there), with the
  staged diff in a window beside it that goes when it does; git's `commit.template`, when
  set, is put at its top when git has said where it is, if nothing has been typed.
- **Pushing and credentials:** non-interactive (`GIT_TERMINAL_PROMPT=0`, no terminal);
  git's configured credential helper answers or the push fails with git's message. What git
  prints goes through `redact` (user information of URLs removed) before the echo area,
  `*Messages*` and the process buffer. Progress is the echo area's `Running git push…` and
  the process buffer's `run` line until it ends; git's own progress lines are not streamed
  (the process API gives standard error when the program has ended).
- **Lines of a hunk:** in visual state, `s`, `u` and `x` act on the selected lines only, as
  magit does on a region: a patch of them (`diff::partial_patch`; forward, an unselected
  removal is context and an unselected addition goes; in reverse, the other way) is applied
  with `git apply --recount`.
- **Keys (evil-collection):** `p` and `P` push, `O` reset, `_` revert, `-` revert without
  committing, `z` stash (evil-collection-magit-use-z-for-folds is off in the owner's
  configuration, so the `z` folding keys are now in jj views only), `` ` `` the process
  buffer, `h` and `?` dispatch, `a` apply. With evil off, magit's own: `V`, `X`, `$`.
- **Not done:** `w` in the rebase menu (reword a past commit; see VC-0011), worktrees,
  submodules, remotes (`M`), bisect, notes, patches, merge preview, merge with an edited
  message, stashing the worktree only, the `-v` commit switch, reflog, word refinement,
  forge.

## VC-0009 Blame is a view of chunks

- **Date:** 2026-11-16
- **Decision:** `magit-blame-addition` (`SPC g b`, new: the owner's configuration has no key
  for it) reads `git blame --porcelain` (with the blame menu's arguments, `-w` by default)
  and shows magit-blame's "headings" style as a view of its own, `magit-blame: proj`: a
  section per chunk, headed by the short hash, author, date (UTC) and summary, its lines
  below. Point starts on the line it was on in the file. The section motions go from chunk
  to chunk (`C-j`, `C-k`, as evil-collection's magit-blame has them), `RET` shows the
  commit, `q` goes back. Uncommitted lines are headed `Not committed yet`.
- **Alternatives:** annotations in the file's own buffer (magit's overlays); edom has no
  overlays or margins, and the engine would need both.

## VC-0010 The process buffer

- **Date:** 2026-11-16
- **Decision:** every job that changes a repository (`vc_act`) is written down before it
  runs: one entry per program, with its command line without the options every run has, then
  what it printed and its exit status. `vc-process: proj` (`` ` ``) shows them as sections,
  the last open and the others folded, as magit-process does, and is written again when an
  entry changes. The last 100 runs per repository are kept, in memory. Runs that only read
  the repository for a view are not written down (magit lists those only with
  `magit-git-debug`).

## VC-0011 Interactive rebase through a list buffer, with `cp` as git's sequence editor

- **Date:** 2026-11-16
- **Decision:** `r i` (and `r m`, `r k`, which start with that commit's line set to `edit` or
  `drop`) reads the commits from the one at point to `HEAD` and opens `git-rebase-todo:
  proj`, ordinary text with git's lines and the instructions as comments, in normal state.
  evil-collection's keys set a line's action (`p`, `r`, `e`, `s`, `f`, `d`, then on to the
  next line) and `M-k`, `M-j` move a commit; each is an edit, so `u` undoes it. `C-c C-c`
  (`Z Z`) writes the text to `EDOM_REBASE_TODO` in the git directory and runs `git rebase -i`
  with `GIT_SEQUENCE_EDITOR` set to `cp -- '<that file>'`: git runs its sequence editor as it
  runs any (through `sh`, with the file to edit after it), and `cp` puts the list there. edom
  runs no shell itself. `r e` while rebasing edits the rest of the running rebase's list and
  writes it back to git's file.
- **Messages:** `GIT_EDITOR=true` everywhere, so `reword` and `squash` keep the messages git
  proposes; a message is changed when the rebase stops at an `edit` (`c w`, then `r r`).
  magit's `r w` (reword a past commit) is not done for that reason.
- **Alternatives:** an `exec git commit --amend -m …` line per reword (a shell command line
  edom would have to quote); a helper program as the editor (there is none); with-editor's
  way, the edit server (a child would need its socket path, and a headless test could not
  answer it).

## VC-0012 The rest of majutsu

- **Date:** 2026-11-16
- **Decision:** `core/src/vc/jj_more.rs`, menus in `menus.rs`. `r` (rebase), `s` (squash),
  `S` (split), `a` (absorb), `b` (bookmarks, now with rename, forget, track, untrack, and `m`
  moving forwards only, `M` backwards too, as majutsu has them), `P`, `f`, `F` (push and
  fetch with jj's arguments), `X` (operations), `L` (the log's revset and limit, kept by the
  log buffer), `?` and `SPC g J` (dispatch), `R` restore (the file at point or the change,
  after a yes), duplicate, evolog (`? v`: the commits a change has been; `RET` shows one),
  the operation log (`X l`: `u` restores the repository to the operation at point and `r`
  reverts it, both after a yes, in layers `jj-op-log` over the jj ones; `RET` shows `jj op
  show --patch`), and the working copy's conflicts (`jj resolve --list`) as `Unresolved
  conflicts` in the log, each file visited by `RET` and resolved with `? 1` (`:ours`) or
  `? 2` (`:theirs`).
- **Rebase and squash keep VC-0004's picking:** the menu's `s`, `r`, `b` (`t` in squash)
  choose what moves from the change at point; the destination is picked in the log with
  `RET`, `A` or `I`. The menu's switches go with it. majutsu's several sources and
  destinations at once are not done.
- **Revsets:** on `L` `-r`, as majutsu-evil has it; `/` stays evil's search.
- **Not done:** hunk and line selection for squash and split (jj takes a partial selection
  only from a diff editor), workspaces, sparse, signing, metaedit, simplify-parents, jj
  revert, op diff, annotate, ediff, Gerrit.

## VC-0013 Version control is three packages: `vc`, `jj` and `magit`

*Revised by decision 0138: the jj porcelain is the package `majutsu` (majutsu's name), its
op-log layer `majutsu-op-log` (the main layer's id stays `jj`), and the missing-porcelain
message names it (`enable majutsu`); below, `jj` as a package's name means `majutsu`.*

*Revised 2026-11-28 (docs/design/package-model.md §7 step 3): `vc` no longer knows its
porcelains, so that each can live in a repository of its own with `vc` as a dependency.
The porcelains supply what was vc's data about them: a view's kind is a porcelain's `Kind`
behind an opaque `ViewKind` (its package, mode and slot, whether it reads diffs, and a
downcast), majutsu's `JjView` and magit's `GitView` (with `GitDiffWhat`); `Info` keeps
`diff_sides` and the porcelain's own `extra` (`JjInfo`, `GitInfo` with `Sequence`); the
waiting rebase or squash is majutsu's `Pending`, kept opaque on the view; a message
buffer's `MessageAction` is a porcelain's `Message` (`JjMessage`, `GitMessage`), which gives
the comment prefix, the draft's name and the steps that finish it, while vc keeps the
buffer's life (open, strip, finish and abort keys, keep on failure, the draft); `RET` on a
change, commit, stash or operation is the porcelain's `visit`; each porcelain defines its
own modes (`define_modes`), vc only `magit-section-mode` and `vc-process-mode`. The process
view's mode is the first porcelain's that names one (`magit-process-mode` while magit is
enabled, as before), else `vc-process-mode`. The missing-porcelain message names the kind's
package. Unchanged: every mode, slot, buffer name, command and key. Still vc's: `Thing`
(with jj's and git's things), `jj_step`, `git_step` and its manifest's `git` and `jj` (the
mode line's head reads them itself). vc's tests drive it alone over a fake porcelain
(`packages/vc/tests/fake.rs`); the tests that drive magit or majutsu are in their crates,
and `edom-vc` has no porcelain among its dev-dependencies. "Why `ViewKind` keeps both
families" below no longer holds.*

- **Date:** 2026-11-18
- **Context:** Decision 0039's plan, step 6: `core/src/vc/` (9,200 lines) leaves the core
  as two packages, `magit` and `jj`. The section renderer and the transient menus are used
  by helia's lists too; the mode line's branch, terminals and session restore read version
  control state.
- **Decision: a shared base is a package, `vc`** (`packages/vc`, crate `edom-vc`), and the
  porcelains are `jj` (`packages/majutsu`: `jj.rs`, `jj_more.rs`, majutsu's half of the menus)
  and `magit` (`packages/magit`: `git.rs`, `magit.rs`, `blame.rs`, `rebase.rs`, magit's half
  of the menus), each depending on `vc` (decision 0043). `vc` holds what both use: the
  views (`View`, `ViewKind` with both families' kinds as data, `Info`), the job runner that
  runs `jj` and `git` one at a time per repository, rendering and folding, the section
  commands (`section-*`, `vc-visit`, `vc-refresh`, `vc-quit`), the message buffers
  (`vc-message-finish` writes the `jj describe`, `jj commit`, `git commit` or `git tag -a`;
  `jj_step` and `git_step` are its), the process buffer, diff parsing, and the mode line's
  branch. A porcelain adds a `Porcelain` when enabled (which views it owns, the steps that
  read one, how to build its sections, where point goes first, `RET` while an operation
  waits) and takes it away when disabled; a view whose porcelain is not there says
  `No package reads this buffer: enable jj (package-enable)` when read again.
  - **Why not the base in the core:** the core would keep 3,000 lines of jobs, views and
    message buffers with dispatch into packages, and the facade would have to offer some
    thirty `vc_*` methods; as a package, the core keeps only the mode line's type and three
    hooks, and the base's interface is its crate's (as `edom-lsp`'s is for helia).
  - **Why `ViewKind` keeps both families:** it is data the base dispatches on and keeps a
    buffer of each kind per repository by; making it open (a family name and a key) would
    change every match in 6,000 lines for no owner-visible gain.
- **What stays in the core:** the section renderer (`core/src/section.rs`, was
  `core/src/vc/section.rs`; `edom_core::section` as before) and the transient menus
  (`core/src/transient.rs`, now `pub`: `Menu`, `Group`, `Arg`, `define_transient`,
  `register_transient`, `transient_open`, `transient_args`), which helia's lists and other
  features use; `VcHead`, the mode line's type, as `LspStatus` is.
- **Hooks** (the core no longer calls version control by name):
  - `VcHead`: the mode line's branch (`Editor::vc_head`, the engine's and the clicks'
    question). With `vc` disabled it is `None`: the mode line shows no branch.
  - `VcBuffer`: what a buffer is to a version control package, its repository and whether
    it is a view, a message buffer or another (a rebase's list, `magit`'s). The session
    keeps no view or message buffer, the default directory of such a buffer is its
    repository, and the engine's icon is the branch for a view (`Editor::vc_buffer`,
    `is_vc_view`).
  - `TerminalCommandEnded`: a command ended in a terminal, so the heads may have moved.
  - The existing `Poll` (jobs and heads), `BufferRemoved`, `AfterSave` and `TrustChanged`
    (heads again; views of repositories now trusted read again) and `FocusLayer` (the
    `vc`, `vc-message`, `jj`, `jj-op-log`, `magit` and `git-rebase` layers) replace the
    core's calls; the core's `Want::Vc` focus test went.
- **Unchanged:** every command name, key, docstring, layer and menu. `SPC g g` (magit-status)
  is bound by `magit` when evil installs its layers. The `z a`/`z o`/`z c`/`z R`/`z M` keys
  of the section commands in jj's layer are bound by `jj`. The principal that runs `jj` and
  `git` is still `vc` (`list-grants`), now the package's, with those two programs in its
  manifest instead of the core's defaults. Rebase lists are `magit`'s state.
- **Tests:** `core/tests/vc.rs` and `vc_menus.rs` moved to `packages/vc/tests` (they drive
  all three packages, as the app has them; `edom-vc` dev-depends on `edom-majutsu` and
  `edom-magit`), with the sources they expect renamed, plus a test that `vc` cannot be
  disabled while a porcelain needs it, and that with all three disabled the mode line has no
  branch and typing goes on, and they come back.
- **Changed for packages:** `PACKAGE_API_VERSION` is 4; the facade has `VcHead`,
  `VcBuffer`, `VcBufferKind`, `section::{face, Area}`, a `transient` module,
  `evil::EVIL_LEADER_LAYER`, and the editor methods `apply_ops`, `buffer_project_dir`,
  `define_transient`, `delete_window`, `evil_set_state` (now `pub`), `open_directory`,
  `read_file`, `register_transient`, `transient_args`, `transient_open`;
  `FileAccess::home_dir` is `pub`.
- **Alternatives:** a crate `edom-section` for the renderer (it is 300 lines with no
  dependency of its own; a crate would only move it); one `vc` package holding both
  porcelains (the owner asked for `magit` and `jj` apart, and uses jj only in some
  repositories); porcelains as hooks in the core (the dispatch is between packages, which
  0043 lets talk crate to crate).

## VC-0014 Bounds on a job: output, deadline, the process buffer, one queue per repository

- **Date:** 2026-11-21
- **Context:** spec/packages/vc.md R31 to R33, R38 to R41 (divergences D1 to D3, D5 to D8):
  a step read its output to the end, nothing had a deadline, so a hung read held its
  repository's queue for good; the process buffer kept every run whole and charged a
  failure to the job's first entry by index.
- **Decision:** a step's standard output is read to 32 MiB (`STDOUT_LIMIT`), the program
  killed at the next byte. Each step of a view's read and of a head lookup has a deadline of
  60 s (`READ_DEADLINE`; `set_vc_read_deadline` for tests), kept by a watcher thread that
  waits on a channel the step drops when it ends; a `vc_act` has none, since `C-g` cancels
  it and a push may rightly take minutes. Jobs are queued by the repository's path resolved
  through the broker (`canonicalize`), cached per spelling. A job ends with `Finished`, the
  outputs of the steps that ran and the failure with the failing step's status; the process
  buffer's entries have ids, a job marks only its own, a run's output is cut to 256 KiB,
  and old runs are dropped oldest first but never while running. The head lookup and view
  reads have no reporter; `--color` and `--config` have their values skipped in the
  reporter's words.
- **Alternatives:** the editor's injected clock for the deadline (the watcher runs off the
  editor's thread and a test sets a short deadline instead); a deadline on acts too (a slow
  push would be killed); keeping indices and rewriting them on every drop (ids are simpler).

## VC-0015 A failed message is opened again

- **Date:** 2026-11-21
- **Context:** spec/packages/vc.md R43, R44 (D9): `vc-message-finish` closed the buffer
  before acting, so a refused commit or an immutable change lost what was written.
- **Decision:** the buffer still closes at once (the owner goes back to work while the
  program runs); on failure a message buffer of the same action and repository is opened
  again with the text as it was finished. It is shown when the selected window still shows
  the buffer finishing went back to; otherwise it is made but not shown and the echo area
  says `FAILURE (NAME is ready)`.
- **Alternatives:** keep the buffer open until the job answers (the owner would wait on a
  hook, and the window would show a buffer that is about to go); keep the text in a ring
  only (the owner would have to know to look).

## VC-0016 Unmerged files in a diff; what the package API gained

- **Date:** 2026-11-21
- **Context:** R49, R50 and P2 (D13, D14, D16).
- **Decision:** `diff --cc` and `diff --combined` start a file of status `unmerged`; its hunk
  sections carry `Thing::None`, so the porcelains' `s`, `u` and `x` find no patch to apply
  (staging the file itself, `git add`, still marks it resolved). The package API gains
  `edom_api::unicode::shown_name` (a view's name and the head's label are cleaned with it;
  `vc::shown_base` for buffer names) and `Ed::file_changed_since_visit` (after a `vc_act`
  only files whose stat changed since the buffer read them are read). Both are additions;
  `PACKAGE_API_VERSION` stays.
- **Alternatives:** parse combined hunks into a kind of their own (nothing applies them);
  compare every buffer's text with its file as before (a read per open buffer on the
  editor's thread after every act).

## VC-0018 magit reads what it stages with fixed prefixes, and each patch is its own file

- **Date:** 2026-11-21
- **Context:** the hardening pass of `docs/spec/packages/magit.md` found that a repository's
  `diff.noprefix` broke every hunk patch, that unmerged files were never shown and their
  combined diff was read as part of the file before them, and that every `git apply` read
  one shared `GITDIR/EDOM_HUNK.patch`, overwritten by the next command before a queued
  apply read it.
- **Decision:** the diffs read into sections (`git diff`, `--cached`, `git show`) are asked
  for with `--src-prefix=a/ --dst-prefix=b/ --no-relative`. Combined diffs (`diff --cc`,
  `diff --combined`) and `* Unmerged path` lines are dropped before parsing; unmerged files
  are listed with the unstaged changes as `unmerged   PATH`, `s` runs `git add` (marks it
  resolved), `x` refuses. Each apply writes `GITDIR/EDOM_HUNK-PID-N.patch` with `O_EXCL`
  (`create_new`: never another command's file, never through a link), a discard only after
  its yes, and removes it when the job answers. The commits not pushed are read with
  `-n256`, as the log is.
- **Alternatives:** patches on `git apply`'s standard input (the job steps have no standard
  input to give; a vc change for one caller); fixing `vc`'s parser to start a file at `diff
  --cc` (the `vc` package's, its own divergence D13; magit drops the text either way, since
  a combined diff is not a patch `git apply` takes); a random file name (a counter with
  `O_EXCL` and retries is enough and testable).

## VC-0019 One rebase list per repository; `--root` only for a root; no merges

- **Date:** 2026-11-21
- **Decision:** while a repository has a rebase list open, `r i`, `r m`, `r k` and `r e`
  show it and say `A rebase list is open`; a list whose commits arrive after another opened
  is refused the same way. A list from `HASH^` falls back to every commit and `--root` only
  when `git rev-parse --verify --quiet HASH^` fails and the same of `HASH` succeeds; any
  other failure ends with git's message, so a typo at `Rebase from commit:` offers nothing.
  `--rebase-merges` with an interactive rebase fails before anything is read: the list is
  picks only and git's `label`, `reset` and `merge` lines would be lost.
- **Alternatives:** one list file per buffer (two lists of one repository would still race
  for git's one rebase); reading `--rebase-merges` lists with their `label`/`merge` lines
  (a bigger editor for a rarely used switch; left for later).

## VC-0020 Answers are names; blame keeps its arguments and line

- **Date:** 2026-11-21
- **Decision:** every magit question that names a revision, branch, tag, remote, stash or
  file refuses an answer starting with `-` (`Not a name: ANSWER`), so no answer reaches git
  as an option. `git blame` runs with `--no-textconv` (blame applies textconv by default;
  the diffs already do not, A-02), with the blame menu's arguments as they were when it was
  asked (the view keeps them for every later read), and blaming a file already shown goes
  to the line asked for when the new read arrives.
- **Alternatives:** `--end-of-options` before each name (git takes it in most commands but
  not all of those magit runs, and a refused answer says what was wrong).

## VC-0022 majutsu quotes paths, limits the log, and refuses names that look like options

- **Date:** 2026-11-21
- **Context:** `spec/packages/majutsu.md` D4 to D8. Paths went to jj as `file:PATH`, which jj
  parses as a fileset expression, so a file named `a|b` named two files and one with a
  space did not parse. The log was read whole when `revsets.log` was `all()`. `u` named the
  operation the last read found even when a change had run since. A typed bookmark or
  operation starting with `-` reached jj as an option. `majutsu-ignore` read `.gitignore`
  with no limit, took an unreadable one for an empty one (and so replaced it), and wrote
  through a link.
- **Decision:** every path is a quoted fileset string (`file:"PATH"`, `\` and `"`
  escaped); the file at point is one path for split. The log is read with `--limit=1000`
  unless the log menu sets a limit, and says so at its end when it got 1000 changes. The
  undo question names the operation only while no job runs or waits (`vc_busy`). Answers
  naming things to jj are refused when they start with `-` (`Not a name: ANSWER`).
  `.gitignore` is read with a 1 MiB limit, only a missing one counts as empty, a link is
  refused, and a pattern with a line break is refused.
- **Alternatives:** passing `--` before positional names (jj's subcommands take names after
  options and some take several kinds; `--` does not fit `bookmark rename OLD NEW` with
  options after); `root-file:` patterns (also an expression); tracking the operation id
  per job to name it after a change (jj's op log would have to be read again before the
  question; the plain question is enough).
- **Tested:** `packages/majutsu/tests/majutsu.rs`, `packages/majutsu/src/jj.rs` (the
  fileset, name and limit unit tests).

## VC-0023 One diff view for both porcelains, and magit's and majutsu's diff menus

- **Date:** 2026-11-22
- **Context:** decision 0171. Diff buffers were sections with no header, diffstat,
  refinement or context change, and `RET` went to the working tree's file.
- **Decision:** `vc`'s `diffview` holds refinement, context, the diffstat and visiting by
  side; `GitDiff` names what it compares (`GitDiffWhat`) and jj has `JjCompare`; a view is
  opened with arguments (`vc_open_with`) and a porcelain gives new views the arguments
  remembered per repository. magit's keys follow evil-collection in normal state (`=` less
  context, `g d` the diffstat, `-` reverse) and magit's with evil off; majutsu's are the
  same with `D` its diff menu.
- **Alternatives:** see decision 0171.
- **Tested:** `packages/vc/tests/vc_diffs.rs` (real git and jj), `packages/vc/src/diff.rs`,
  `packages/vc/src/diffview.rs`, `packages/magit/src/diff.rs`, `packages/majutsu/src/diff.rs`
  unit tests.

## VC-0024 Diff views after the seventh pass: bounded refinement, patches as printed, fresh copies

- **Date:** 2026-11-24
- **Context:** spec/packages/vc.md D29 to D34, magit.md D19 and D21, majutsu.md D13.
- **Decision:**
  - A view keeps its read's generation in an `Arc<AtomicU64>` (`View::refine_live`) that
    the refinement thread reads before every block; a read that replaces the view's, or
    the view's end (`u64::MAX`), stops it there. A read's refinement fills at most 16 Mi
    comparison cells (`REFINE_VIEW_CELLS`); the hunk that would pass them and those after
    are left unrefined. Drawing every hunk finds each hunk's node through one table by key.
  - Diffs are split at line feeds only; a CRLF line keeps its `\r` in the hunk and its
    patches and is shown without it. A patch holding U+FFFD is refused
    (`Cannot act on a diff that is not UTF-8: PATH`): the job's output is decoded lossily,
    so U+FFFD is where bytes that were not UTF-8 stood. A file whose own text has U+FFFD
    is refused too; that errs on the side of not acting, and carrying a "lossy" flag from
    the job's bytes through `Output`, `parse` and the sections was more than the case is
    worth.
  - `unquote` undoes `\a \b \f \v`; a `diff --git` line gives a path only when it is
    quoted or splits into equal halves `a/P b/P`; else the file has the empty path, which
    `checked_path` refuses with `No path for this file`, and is shown by its line.
  - A copy of a revision is shown from its buffer only when the revision is a full object
    id (40 or 64 hex digits); any other name is read again into the same buffer. The copy
    is shown only if the owner is still in the buffer he asked from and no prompt is open;
    else `PATH.~REV~ is ready`.
  - magit's diff and revision buffers run `git rev-parse --absolute-git-dir` as their last
    step, as the status does, and their patches go there; `--submodule=short` is one of
    `DIFF_OPTIONS`.
- **Alternatives:** resolving `.git` files by hand (`gitdir:`) on the editor's thread
  instead of asking git: a second implementation of git's rule, and a read on the editor's
  thread. Stopping the refinement through a channel: the atomic is enough, as the thread
  only needs to know whether to go on.
- **Left:** majutsu D12 (whether jj quotes a name with a line break in `--git` output) needs
  jj's behaviour checked; R77's equal-halves rule bounds what such a name can do to a
  file with no path, but a name holding a whole `diff --git` line can still start a file
  of its own.
- **Tested:** `packages/vc/src/diff.rs` and `packages/vc/src/diffview.rs` unit tests,
  `packages/vc/tests/vc_diffs.rs`, `packages/vc/tests/magit_fixes.rs` (see the specs'
  Conformance).
