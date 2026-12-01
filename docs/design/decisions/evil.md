# Decisions: evil (vim-style modal editing)

Same format as `../decisions.md`. The model is the project owner's Emacs configuration
(`evil.el`, `keybinds.el`): evil with `evil-want-C-u-scroll`, `evil-move-cursor-back nil`,
undo-tree, and a Doom-style `SPC` leader.

## EV-0001 Evil is off in the core by default and on in the app

- **Date:** 2026-11-14
- **Context:** Most tests and the bench type text through `Editor::new()` and expect the Emacs
  bindings.
- **Decision:** `Editor::new()` is unchanged: no evil commands, no evil layers. The first
  `Editor::set_evil(true)` defines them and enters normal state; `set_evil(false)` disables every
  evil layer again. `edom-shell` turns evil on at startup and has `--emacs` to leave it off.
  Bench runs (`--bench-keys`) leave it off, so the bench scripts and their numbers mean what they
  meant before. The cost evil adds to a key in insert state has not been measured.
- **Alternatives:** starting bench runs in insert state (measures evil's hooks too, but changes
  what the recorded numbers in `measurements.md` measured).
- **Revised by** EV-0030: `Editor::new()` installs evil's commands and layers, off; the
  first `set_evil(true)` no longer defines them.

## EV-0002 States are keymap layers; every key is a named command

- **Date:** 2026-11-14
- **Decision:** Six layers above the per-buffer layers (100) and below the prefix-argument
  layer (1000):

  | Layer                   | Precedence | On when                                           |
  |-------------------------|-----------:|---------------------------------------------------|
  | `evil-motion`           | 200        | normal, visual, operator pending                  |
  | `evil-normal`           | 210        | normal, no operator pending                       |
  | `evil-visual`           | 210        | visual                                            |
  | `evil-operator-pending` | 210        | after an operator key, until the motion arrives   |
  | `evil-insert`           | 210        | insert (binds `ESC`, `C-w` and `s-/`)             |
  | `evil-leader`           | 300        | normal and visual, no operator pending            |

  (Corrected 2026-11-21 to what the code does: the operators are more than `d`, `c`, `y`
  (EV-0032), `evil-insert` binds `C-w` (`evil-delete-backward-word`) and `s-/` too, and the
  leader layers are off while an operator waits, EV-0031. `evil-leader-key` (300) takes
  `evil-leader`'s place when the leader key is not `SPC`.)

  A state change calls `set_layer_enabled` on these and nothing else. Lookup is the existing
  trie lookup. Keys no evil layer binds fall through to the buffer layer and `global`, which is
  how the Emacs chords and the Lisp keys (`C-c u`, `C-c s`, `C-c d`) work in every state.
  Outside insert state the self-insert fallback is off, so an unbound printable key is reported
  as undefined.
- **Operator pending is not a state.** `evil_state()` stays `Normal`; `evil_pending_operator()`
  says which operator waits. `d` is an ordinary command that records the operator and swaps
  `evil-normal` for `evil-operator-pending`. A motion command moves point, or, when an operator
  is pending, hands its range to the operator. `dd` works because the operator layer binds `d` to
  `evil-delete` again.
- **Effect classes.** A motion command is `local`, and it is the same command that completes
  `d w`, where the buffer does change. The effect class describes the command run on its own.
  `describe-key` on such a sequence adds "Completes the operator evil-delete (effect:
  reversible)". The same holds for `r`: `evil-replace` only starts reading and the edit is made
  by `evil-char-argument`. Both are declared `local`; their docstrings say what follows. If the
  effect class is later enforced for macros and agents, the check has to look at the pending
  operator, not only at the command.
- **Counts are the prefix argument.** `1` to `9` are bound to the existing `digit-argument` in
  `evil-motion`. That command turns on the `universal-argument` layer, which takes further digits,
  `0` included. So `0` is `evil-beginning-of-line` unless a count is in progress, with no special
  case. The operator's count and the motion's multiply (`2d3w`).
- **Alternatives:** a separate modal key parser beside the keymaps (violates invariant 2:
  `describe-key` could not explain its keys); binding every operator and motion pair as a key
  sequence in the trie (no way to put a count in the middle).

## EV-0003 describe-key reads through operators

- **Date:** 2026-11-14
- **Context:** `d d` is two commands, not one key sequence, so plain trie lookup of `d d` finds
  nothing.
- **Decision:** `Editor::describe_key` (and the interactive command) resolve a sequence that
  the trie does not bind as: an operator key, an optional count, then a lookup of the rest in the
  layers that would be on after the operator. `d d` is `evil-delete` in `evil-operator-pending`;
  `d i w` is `evil-inner-word`. Interactively, `SPC h k d` keeps reading instead of describing `d`
  at once. `describe-key` of `d` alone, through the API, still reports `evil-delete` in
  `evil-normal`.
- **Not done:** a count before the operator (`2 d d`) is not resolved; `2` alone is described as
  `digit-argument`.

## EV-0004 Reading one more key: `f`, `t`, `r`

- **Date:** 2026-11-14
- **Decision:** `f`, `F`, `t`, `T` and `r` are commands that set "the next printable key is a
  character argument". Key dispatch then runs the named command `evil-char-argument` with that key
  instead of looking it up. `describe-key` reports it in the pseudo-layer `evil-read-char`, the way
  `self-insert-command` is reported in `default`. A key that is not printable (`ESC`) cancels the
  read and is looked up normally.
- **Alternatives:** a transient layer binding every character (the keymap has no default
  binding, and the set of characters is open).

## EV-0005 A visit to insert state is one undo step, through a held undo group

- **Date:** 2026-11-14
- **Context:** The core groups transactions into undo steps by group: one fresh group per
  native command, with opt-in amalgamation of typed characters.
- **Decision:** The editor gets `held_group`. While it is set, every native command records
  into that group instead of a fresh one. Entering insert state holds the group of the command
  that entered it, so the delete of `cw` or the new line of `o` is in the same step as the typing.
  Leaving insert state releases it, and so does leaving the buffer (EV-0011). Nothing bypasses
  the log: each keystroke is still its own transaction, and `UndoTree::record` joins them into
  one step because the group is the same.
  `.` holds a fresh group for the whole replay, so a repeat is one step.
- **Lisp edits keep their own group** (the `invoke` id). A Lisp command run in the middle of an
  insert therefore splits the visit into three steps: typing before, the command, typing after.
  Undo inside insert state (`C-/`) undoes the visit so far and what is typed next starts a new
  branch.
- **Alternatives:** raising the amalgamation limit (does not cover the operator part or `RET`
  and `DEL`); merging undo nodes after the fact (the tree is append-only by design).

## EV-0006 Normal-state cursor and `evil-move-cursor-back nil`

- **Date:** 2026-11-14
- **Decision:** Leaving insert state does not move point. As in evil, point may not rest after
  the last character of a non-empty line outside insert state, so after every command, and before
  every key, point is moved back onto the last character if it is there. That is the only case in
  which `ESC` moves the cursor. A Lisp command can leave point at the end of a line; it is put
  back when the next key arrives.

## EV-0007 Selection, register, requests to the host

- **Date:** 2026-11-14
- **Selection:** visual state keeps an anchor in the editor; point is the other end.
  `Editor::selection()` returns anchor, head, the linewise flag and the covered range
  `[start, end)` for rendering. A characterwise selection includes the character under each end.
  The state was per editor at first, and switching buffers ended visual state; EV-0011
  made state and anchor the buffer's.
- **Register:** only the unnamed register, which is the newest entry of the kill ring. Evil
  remembers whether that entry was stored linewise (by the ring's length at the time), so `yy`
  followed by `p` pastes lines, and a later Emacs `C-k` makes `p` paste characters.
- **Lines:** the buffer's lines are the rope's: a trailing newline starts a last empty line, as
  in Emacs. `G` goes there. Deleting the last lines of a buffer takes the line break before them.
- **Requests:** a command cannot reach the window. `Editor::request_quit` and
  `request_scroll` set fields of a small `Requests` value that the shell takes after each key
  (`take_requests`). It is a flag and a counter, so a host that never takes them accumulates
  nothing. `SPC q q` (`save-buffers-kill-terminal`, effect `external`) sets the flag.
- **Scrolling:** the core has no viewport. `C-d`/`C-u` move point by half of
  `Editor::window_lines()` (the shell reports its row count after each frame) and ask the host to
  scroll by as much; `M-j`/`M-k`/`<next>`/`<prior>` do the same by one line. The owner's
  configuration repeats the one-line scroll on a timer while the key is held; here key repeat
  does that.

## EV-0008 `.` replays keys

- **Date:** 2026-11-14
- **Decision:** Evil records the keys typed since the editor was last idle in normal state.
  When it is idle again and the transaction log has grown by an edit, those keys become the last
  change. `.` feeds them through `handle_key` again under one held undo group. A leading count is
  stored apart; a count given to `.` replaces it.
- **Limits:** a change that ran a Lisp command is not recorded (the replay runs inside the
  core and cannot dispatch to the Lisp host), and neither is a change made in visual state. In
  both cases `.` repeats the change before. A count inside the keys is kept (`d2w` then `3.`
  deletes six words; vim would delete three). Inserts do not take counts (`3ix` inserts once).
- **Revised by** EV-0035: `.` is Vim's: counts folded into one, visual changes over the
  same extent, inserts with counts, changes that ran a Lisp command.

## EV-0009 Leader map

- **Date:** 2026-11-14
- **Decision:** `evil-leader` binds only entries of the owner's `keybinds.el` that have a
  counterpart today: `SPC u` (`universal-argument`), `SPC h k` (`describe-key`), `SPC x`
  (`scratch-buffer`), `SPC b ]` and `SPC b [` (`next-buffer`, `previous-buffer`), `SPC q q`
  (`save-buffers-kill-terminal`). The last four commands are new native commands, defined with
  evil and named as in Emacs.
- **Not mapped,** with what each needs:
  - `SPC ;`, `SPC e r`, `SPC e b`, `SPC b e`: evaluating a region or buffer in a Lisp.
  - `SPC SPC`, `SPC .`, `SPC >`, `SPC p f`, `SPC f r`, `SPC f R/D/C/y`, `SPC c e *`, `SPC c n f/p`,
    `SPC b r`: files (visiting, a file name per buffer, recent files, projects).
  - `SPC ,`, `SPC b b`, `SPC b B`, `SPC :`, `SPC h f/v/o/w`: a minibuffer with completion.
  - `SPC b d`, `SPC b k`, `SPC b K`, `SPC b C-k`: removing a buffer node (see A-0001).
  - `SPC b l`: a buffer history. `SPC b R`: renaming a node. `SPC b y`: a system clipboard.
  - `SPC d`: dired. `SPC ?`, `SPC s *`: search (ripgrep, in-buffer search, imenu).
  - `SPC w`: windows. `SPC S-SPC`, `SPC C-SPC`, `SPC C-.`: other windows and frames.
  - `SPC TAB *`: tabs and workspaces. `SPC p p`: projects.
  - `SPC c n r`, `SPC t *`, `SPC g *`, `SPC m *`: processes (nix, terminals, magit and jj,
    SuperDirt and Tidal).
  - `SPC c t s/v/f`: minor modes (spell check, visual-line, auto-fill).
  - `SPC h c`, `SPC h m`, `SPC h F`, `SPC h .`: describe-char, modes, faces, local help.
  - `SPC n *`: org. `SPC r *`: the helianthus notes commands.
  - `SPC q r`, `SPC q R`: reloading the configuration and restarting a daemon.

## EV-0010 What is not implemented

- **Date:** 2026-11-14
- Registers other than the unnamed one, marks, macros, search (`/`, `n`, `*`), ex commands,
  `>` and `<`, `gu`/`gU`/`g~`, visual block mode, `p` and `J` in visual state, `-` and `+`,
  (2026-11-16: visual block, visual `p`, `>`, `<`, ex commands and marks are done, EV-0018
  to EV-0020; normal-state `>`/`<` operators, `gu`/`gU`/`g~`, macros and named registers
  are not. 2026-11-21: the normal-state `>`/`<` operators and `gu`/`gU`/`g~` are done,
  EV-0032.)
  `H`/`M`/`L`, sentence and paragraph text objects, tag objects.
- The owner's evil extensions: surround, indent-plus objects, commentary, lion, folds, visual
  marks.
- `%` and the bracket objects count brackets in strings and comments like any other.
- `i{` does not treat a multi-line block specially.
- `v$` does not include the line break.
- A count on an insert command is ignored.

## EV-0011 The state belongs to the buffer (supersedes "per editor" in EV-0007)

- **Date:** 2026-11-15
- **Context:** There was one state and one visual anchor for the editor. Moving to another
  window or buffer ended visual state, and insert state went along into whatever buffer came
  next. The owner asked for what evil does in Emacs, where the state is buffer-local.
- **Decision:** Each buffer has its own state and, in visual state, its own anchor. A buffer
  that has not been current yet is in normal state. Leaving a buffer in insert or visual
  state and coming back finds it as it was; the rules that forced visual state back to normal
  on leaving a buffer (`evil_after_command`) or a window (`evil_left_window`) are gone.
  - **Where it is kept.** `Evil` holds the current buffer's state and anchor in the fields it
    always had, and a map from buffer to (state, anchor) for the other buffers that are not
    in normal state. A buffer in normal state has no entry. `Editor::set_current` is the one
    place that assigns the current buffer (showing a buffer, selecting a window, switching
    workspace, removing the current buffer, restoring a session, opening and closing a
    prompt all end there). It calls `evil_enter_buffer`, which swaps the two, cancels what is
    in flight and calls `evil_sync_layers`. The keymap layers are still switched on and off
    for the whole editor (EV-0002); they are those of the current buffer's state. A key costs
    what it did: the swap is one map insert and one removal per change of buffer, and nothing
    is looked up per key.
  - **Two windows on one buffer** share the state and the anchor. The head of the selection is
    the point of the window that looks: `Editor::selection()` for the selected window,
    `Editor::selection_in(buffer, point)` for any other. The engine draws the selection in
    every window that shows the buffer, and every mode line shows the state of its window's
    buffer (`Editor::evil_state_of`). `Editor::evil_state()` is the current buffer's, which is
    the minibuffer while a prompt is open.
  - **The editor's:** the last `f`/`t` find, the last change for `.`, the kill ring and its
    linewise mark, as before.
  - **In flight, and not carried:** a pending operator, a pending character read and a typed
    count are cancelled when the current buffer changes. Selecting another window that shows
    the same buffer cancels them too, though the current buffer stays: an operator typed for
    one window's point must not act at another's. This is what is left of `evil_left_window`.
  - **Undo.** Insert state's held undo group (EV-0005) ends when the buffer is left, and a
    fresh one is held on return, so no undo step spans a visit elsewhere: typing `abc`, going
    away, coming back and typing `def` is two steps. A prompt is the exception (MB-0004): it
    is not a visit elsewhere, and an insert it interrupts goes on as the same step when the
    prompt closes over the same buffer.
  - **`.`** A change is recorded when the keys that made it end idle in normal state without
    the current buffer having changed in between (a window selected, a buffer shown). So an
    insert that was interrupted by leaving the buffer is not the last change, neither when it
    is left nor when it is finished after the return: `.` then repeats the change before it.
  - **The minibuffer** is a buffer with a state like any other. Opening a prompt leaves the
    buffer below in its state and puts the minibuffer in insert state; closing drops the
    minibuffer's state and returns to the buffer's. Nothing is saved and restored by hand any
    more.
  - **Web pages.** "The page has the keyboard" is insert state in the page's buffer, so a page
    left with the keyboard has it again on return. Taking the keyboard back when a new
    document commits or the page's process ends now also reaches a page that is not current
    (`web_leave_typing` puts that buffer in normal state); before, the one state was only
    touched when the page was current. Giving the keyboard to a page that is not current
    (a field focused while a prompt is open) still does not put it in insert state.
  - **Removed buffers** lose their entry (`evil_forget_buffer`, from `remove_node`), and a
    buffer that is removed while current leaves none behind. `set_evil` clears the map: turning
    evil on puts every buffer in normal state.
  - **Sessions** do not save the state. Restored buffers start in normal state.
- **Alternatives:** the state as a field of the buffer in the tree (the tree would carry
  editor mode, and every `evil.state` in the commands would become a lookup; the map is
  private to evil and the commands did not change); enabling the evil layers per buffer with
  `set_in_buffer` so that no swap is needed (six lists of buffers to keep in step, and the
  pending operator, which is the editor's, also decides which layers are on); a state per
  window (two windows on one buffer would disagree about whether typing inserts).
- **Existing tests that changed,** each because it stated the editor-wide rule:
  - `core/tests/workspaces.rs`:
    `the_evil_state_is_one_for_the_editor_and_goes_along_between_workspaces` became
    `the_evil_state_is_the_buffers_and_stays_behind_between_workspaces`.
    `counts_step_several_places_or_not_at_all` enters insert state again in each workspace it
    arrives in before it uses the Emacs prefix keys.
  - `core/tests/windows.rs`, `meta_h_j_k_l_are_window_keys_outside_insert_state_only`:
    `C-h` to another window on the same buffer keeps the visual selection.
  - `engine/src/view/tests/windows.rs`:
    `the_mode_line_of_a_window_that_is_not_selected_is_dimmed_and_has_no_state` became
    `..._is_dimmed_and_shows_its_buffers_state`.
  - `engine/src/view.rs`, `the_mode_line_text_follows_the_buffer_its_file_and_point`: while a
    prompt is open the mode line says `NORMAL`, the state of the buffer below, not the
    prompt's `INSERT`.
- **Not measured:** the cost of a key was not measured again. The key path is unchanged; the
  frame hashes one `selection_in` per window more than before.

## EV-0012 The add-ons are operators and text objects of the same machinery

- **Date:** 2026-11-15
- **Context:** Row 1 of `../../notes/porting.md`: the owner's `evil.el` enables evil-surround,
  evil-commentary, evil-lion and evil-indent-plus globally with no settings. The versions
  installed on the owner's machine were read and are the specification: evil-surround 1.0.4,
  evil-commentary 20230610.1006, evil-lion 20241120.1351, evil-indent-plus 20230927.1513.
  EV-0013 to EV-0016 say what each does here and where it departs. This entry is what they
  share. It supersedes the lines of EV-0010 that list surround, the indent-plus objects,
  commentary, lion, and the paragraph and tag objects as not implemented.
- **Decision:**
  - **Operators.** `Operator` gets `Surround { newlines }`, `Comment`, `CommentYank` and
    `Align { right }`. They wait for a motion in `evil-operator-pending` like `d`, so counts,
    motions, text objects, `describe-key` (EV-0003) and which-key work for them with no code
    of their own. `apply_pending` is where a span reaches an operator: `d`, `c` and `y` act as
    before, `gc` and `gy` edit, and surround and align go on to read a character.
  - **`ys` is `y` then `s`.** `s` and `S` are bound in `evil-operator-pending` to
    `evil-surround-edit` and `evil-Surround-edit`, as in the package. After `y` they replace
    the pending yank by the pending surround; after `d` and `c` they read the pair to delete
    or change; after `ys` they stand for the line (`yss`).
  - **The last key of an operator, typed again, means lines.** In evil `gcc` works because
    the keys of an operator are bound to "the line" while it is pending. Here `gc` typed
    again in `evil-operator-pending` is `evil-commentary` again (`gcgc`), and `c` is still
    `evil-change`, which, finding `gc` pending, hands it the lines (`Operator::line_key`).
    `gyy` likewise through `evil-yank`. So `describe-key` says of `g c c`: "runs the command
    evil-change. Completes the operator evil-commentary", and which-key shows `c` after `gc`
    with the docstring of `evil-change`, which says so in its last sentence.
  - **One more character.** `CharUse` (EV-0004) gets `SurroundAdd`, `SurroundDelete`,
    `SurroundChange`, `Align` and `Line`. The character is handed to `evil-char-argument`
    as for `f` and `r`, so these commands are declared `local` and their docstrings say
    that the edit is made by `evil-char-argument` (EV-0002).
  - **Tags, function names and patterns are read key by key, not in the minibuffer.**
    `CharUse::Line` keeps reading: each printable key joins the text, which is shown in the
    echo area (`<di`), `DEL` takes a character back (and gives up when there is none),
    `RET` ends it, `>` ends a tag, `ESC` cancels. Each key is `evil-char-argument` in the
    pseudo-layer `evil-read-char`.
  - **Visual state.** `S`, `gS`, `gc`, `gy`, `gl`, `gL` act on the selection. For surround
    and align the selection stays in view until the character arrives. Point goes to the
    start of the selection before the operator acts, as for any evil operator.
  - **Shared edits.** Commentary and align rewrite lines in memory (`rewrite_lines`) and
    replace, in one transaction, only the part of each line that differs. Point stays on
    the character it was on; text added exactly at point goes after point, as with an Emacs
    marker.
- **`.`** The keys of a change are recorded until the editor is idle (EV-0008), and a
  pending character read is not idle. So `ysiw)` is recorded as `y s i w )`, `cs"'` as
  `c s " '`, `glip=` as `g l i p =`, and a tag with its keys: `y s i w < e m >`, including a
  `DEL` typed on the way. The replay types them again; nothing is asked. A count before
  the operator is stored apart as always (`2ysw)` then `3.`).
- **Undo.** Each of these is one transaction made by one command, so one undo step.
- **Per buffer (EV-0011).** A pending add-on operator, a pending character and half-typed
  text are cancelled with everything else in flight when the current buffer changes.
- **What the minibuffer lacked for the tag,** and why it was not used (it was not
  changed):
  1. A prompt is a visit to another buffer: opening it cancels what is in flight and marks
     the keys as not repeatable (EV-0011, MB-0004), so `.` after `ysiw<em>` would have
     nothing to repeat, or would have to open the prompt again. A prompt whose answer is
     recorded for `.` and not asked for again on replay does not exist.
  2. A prompt cannot name a key of its own that accepts (`>` in the package's
     `evil-surround-read-tag-map`).
  3. The prompt's action runs as `exit-minibuffer`, a command of its own, after the keys
     that started it.
  What is lost: editing the tag with motions, history and paste. `set-comment-syntax`
  (EV-0014) does use the minibuffer, through `Prompt` and `PromptAction::Command`.
- **Not done:**
  - Changes made in visual state are not repeated by `.` (the limit of EV-0008): `viwS)`
    then `.` repeats the change before it. In Emacs these repeat.
  - `describe-key` reads through one operator: `y s` and `g c c` are explained, `y s i w`
    and `y s s` are reported as undefined, though typing them works.
  - Visual block mode does not exist, so neither does surrounding a block.
- **Cost.** Timed with the test harness, not the bench (release build, Apple M1 Pro, a
  buffer of 100,000 lines and 4.4 MB, point in the middle; one run, not a distribution):
  `gcc` 8 to 24 µs, `ysiw)` 7 µs, `ds)` 6 µs, `glj=` 8 µs, `dst` with no tag anywhere 252 µs,
  `dii` where the block is the whole buffer 14 ms (it deletes 4.4 MB), `di(` and `ds]` with
  no bracket anywhere 7 to 8 ms. The last two walk half the buffer because the answer needs
  it. `matching_open` and `matching_close` now walk the rope instead of looking up each
  character (the same search took 9 s in an unoptimised build before and 0.16 s after; the
  release figure before was not taken). The tag search looks at most 20,000 characters to
  either side. `core/tests/evil_addons.rs` has a test that fails if these keys scan the
  buffer. The keystroke bench was not run and `measurements.md` has no entry for this.
- **Alternatives:** a keymap layer for "the pending operator's own last key" as evil's
  `evil-operator-shortcut-map` is (then `g c c` would name `evil-commentary-line`, but
  which-key lists only the keys of `evil-motion` and `evil-operator-pending` after an
  operator, so `which_key.rs` would have had to change); surround as commands that parse
  their own keys (invariant 2); the minibuffer for the tag (above).

## EV-0013 Surround

- **Date:** 2026-11-15
- **Model:** evil-surround 1.0.4, default `evil-surround-pairs-alist`. Where it and
  vim-surround differ, this follows evil-surround.
- **Commands and keys:** `evil-surround-edit` (`s` after `y`, `d`, `c`),
  `evil-Surround-edit` (`S` after `y`), `evil-surround-region` (`S` in visual state),
  `evil-Surround-region` (`gS` in visual state).
- **Decision:**
  - **Pairs when adding:** `(` `[` `{` put a space inside, `)` `]` `}` `b` `B` do not, `>`
    is `<` and `>`, `#` is `#{` and `}`, `t` and `<` read a tag, `f` reads a function name
    (`ysiwfprint RET` gives `print(foo)`), any other character surrounds with itself.
  - **`ys{motion}`** surrounds the characters the motion covers. `ysw` is like `cw`: the
    word without the blanks after it (the package adds itself to `evil-change-commands`).
    Point ends on the opening delimiter. A motion that ends at the start of a line (`ys}`)
    stops before the line break, and counts as linewise if it starts in a line's
    indentation. That is evil's rule for every operator; edom applies it for surround
    only, and `d}` is as it was.
  - **`yss`** takes the current line, or count lines, as characters from the first column
    to the end of the line: `yss)` on `  foo` gives `(  foo)`. This is the package's
    `evil-surround-line`; vim-surround skips the indentation.
  - **Linewise motions and selections** (`ysj`, `ysip`, `VS`): the pair goes around the
    first and the last non-blank character. If the lines are several, or were selected in
    visual state, or the command was `yS`, each delimiter goes on a line of its own, without
    the spaces of `(`.
  - **`yS`, `ySS`, visual `gS`** put the delimiters on lines of their own for characters
    too. `cS` and `dS` do nothing, as in the package.
  - **`ds{char}`, `cs{old}{new}`:** the pair is found as the text objects `a{char}` and
    `i{char}` are: brackets and their aliases `b` `B`, `<` `>`, the three quotes, `t` for a
    tag pair. An opening bracket (`ds(`) also takes the blanks and line breaks just inside
    the pair; a closing bracket and the aliases leave them. `csw` and `csW` surround the
    word at point (there is nothing to delete). Point ends where the opening delimiter was.
    `cs` is one edit, so one undo step; in the package it is a delete followed by an insert.
  - **Tags.** What is typed up to the first character that is not a letter, digit, `.` or
    `-` is the name; the rest goes into the opening tag as attributes
    (`ysiw<a href="x">`). When a tag replaces a tag and the new one is ended with `RET`, the
    attributes of the old one are kept (`cst<b RET` on `<a href="x">` gives
    `<b href="x">`); ended with `>` they are dropped.
- **Departures from the package:**
  - No indentation engine. The package calls `newline-and-indent` and `indent-region`, so
    in Emacs the lines between delimiters on their own lines are indented by the major
    mode. Here the delimiters get the indentation of the first line and the text in between
    is left as it is. For `yS` on characters the three lines get the indentation of the
    line the text started on.
  - `ySS` puts the opening delimiter after the line's indentation, not in the first
    column, because nothing would re-indent it afterwards.
  - A linewise surround whose last line is the last line of the buffer: the package adds
    an empty line between the text and the closing delimiter when the buffer ends in a line
    break (it tests `eobp` after the region). That is not copied. A buffer that does not end
    in a line break gets one after the closing delimiter, as in the package.
  - The package keeps the attributes of the last tag it deleted, in a global variable, for
    any later tag ended with `RET`, also for `ys` much later. Here only `cst` keeps them,
    and only those of the tag being replaced.
  - `cs{old}` followed by `ESC` changes nothing. The package has already deleted the old
    pair by then and puts it back as it would add it (`(x)` becomes `( x )`).
  - `ds` or `cs` with a character that names no pair around point says "No surrounding x"
    in the echo area. The package does nothing, silently.
  - A tag is anything from `<name` to the matching `</name>` within 20,000 characters of
    point (EV-0015), not what `sgml-mode` or `nxml-mode` would parse.
  - Counts: `2ysiw)` and `ys2w)` count the motion. `ds` and `cs` take none, as in the
    package (vim-surround's `2ds(` does not exist there either).
- **Edges I could not determine,** with what was done:
  - Whether Emacs' `[[:space:]]`, which decides what `ds(` trims, matches exactly the
    characters Rust's `char::is_whitespace` does. It depends on the buffer's syntax table.
  - `ds<` and `cs<`: the package trims inside the pair only where `<` has open-parenthesis
    syntax (HTML modes, not most others). Here `<` never trims.
  - `ds` on `s` and `p` (sentence, paragraph), and on `w`: defined in the package through
    the text objects, with results that look accidental. `dsw` deletes nothing here and
    `s` and `p` name no pair.
  - Brackets in strings and comments count like any other (EV-0010), so the pair found can
    differ from Emacs', which asks the syntax table.

## EV-0014 Commentary

- **Date:** 2026-11-15
- **Model:** evil-commentary, which hands the region to Emacs' `comment-or-uncomment-region`
  with the default `comment-style` (`indent`) and `comment-empty-lines` (`nil`).
- **Commands and keys:** `evil-commentary` (`gc` in normal and visual state, and after
  itself), `evil-commentary-yank` (`gy`, the same places), `evil-commentary-line` (`s-/` in
  normal, visual and insert state, the one key the package binds in every state),
  `set-comment-syntax` (no key).
- **Decision:**
  - **Toggle.** If every line of the range that is not blank is a comment, the comments
    are taken off. Otherwise every line that is not blank is commented out, the comment
    starting after the blanks all those lines begin with, followed by one space. Blank
    lines are never touched and do not count for the question.
  - **Uncommenting** takes off the comment's start, any repetition of its last character
    (`;;;`, `///`, `##`), and one space; for comments with an end, the end and one space
    before it.
  - **No text object.** vim-commentary has `gc` as an object (`dgc`); evil-commentary
    documents and defines none, so there is none here.
  - **`gy`** copies what the motion covers and then comments its lines. It is not repeated
    by `.`, as the package declares (`:repeat nil`).
  - **Syntax.** `core/src/evil/comment.rs` has a table from file name extension (and a
    few whole names such as `Makefile`) to the comment's start and end. `//`: Rust, Typst,
    the C family, JavaScript, TypeScript. `;` written twice: Racket, Scheme, Lisp, Emacs
    Lisp, Clojure. `#`: Nix, shell, Python, TOML, YAML, Ruby and others. `--`: Haskell,
    Agda, Lean, Lua, SQL. `%`: TeX. `<!-- -->`: Markdown, HTML, XML. `/* */`: CSS.
    `(* *)`: OCaml. `Editor::comment_syntax(buffer)` answers; a buffer with no file or an
    unknown one has none, and then `gc` changes nothing and the echo area says "No comment
    syntax is known for this buffer (set-comment-syntax sets one)".
  - **Setting it.** `Editor::set_comment_syntax(buffer, syntax)` from Rust.
    `set-comment-syntax` from `M-x` (it asks in the minibuffer) or from Lisp with one string
    argument through `run-command` (protocol §7): an extension from the table (`py`), or the
    comment's start and, after a blank, its end (`//`, `/* */`); the empty string goes back
    to the file name. What is set belongs to the buffer and is forgotten with it. Sessions
    do not save it.
- **Departures from the package:**
  - **Always whole lines.** In Emacs `gc$` or `gciw` comments from the middle of a line
    (`foo // bar`), and where the language has comments with an end, only the characters
    covered. Here every motion comments the lines it touches, as vim-commentary does and
    as the task asked.
  - Comments with an end wrap each line (`<!-- a -->` per line). Emacs does the same with
    the default style. A comment end inside the text is not escaped, as Emacs would.
  - The C family gets `//`. Emacs' `c-mode` uses `/* */` for C files by default.
  - "The blanks all those lines begin with" compares characters. Emacs compares columns
    and may split a tab. Lines indented with the same characters behave the same.
  - What makes a line a comment is its start (`//`, one `;`, `#`) after the indentation.
    Emacs asks the mode's syntax, so a `#` that starts a line of a shell here-document, for
    example, is a comment here.
- **Edges I could not determine:**
  - Where point is after `gc` in visual state. evil moves point to the start of the
    selection before an operator runs, and that is done here; whether
    `comment-or-uncomment-region` then leaves it there in every case was not checked
    against Emacs.
  - How Emacs' own modes differ from the table (`comment-start`, `comment-padding`,
    `comment-add` per mode). The table was written from memory of those modes, not read
    from them. Typst, Agda and Lean modes in particular were not checked.

## EV-0015 Indent, paragraph and tag text objects

- **Date:** 2026-11-15
- **Model:** evil-indent-plus with `evil-indent-plus-default-bindings`. Its objects are
  not what the task described from memory; the package and the comment in the owner's
  `evil.el` agree with each other and are followed:

  | Keys | Lines |
  |---|---|
  | `ii` | around point, indented like its line or deeper, with the blank lines in between |
  | `iI` | those, and the first line above that is indented less |
  | `iJ` | those, and the first line below that is indented less too |
  | `ai` `aI` `aJ` | the same, and the blank lines after it, or if there are none those before it |

- **Commands:** `evil-indent-plus-i-indent`, `-a-indent`, `-i-indent-up`, `-a-indent-up`,
  `-i-indent-up-down`, `-a-indent-up-down`; `evil-inner-paragraph`, `evil-a-paragraph`
  (`ip`, `ap`); `evil-inner-tag`, `evil-a-tag` (`it`, `at`). All in
  `evil-operator-pending` and `evil-visual`.
- **Decision:**
  - The indent and paragraph objects are linewise: an operator gets whole lines, and
    visual state becomes linewise. A count is ignored by the indent objects, as in the
    package.
  - The package's rules, kept: the block starts at the first line indented exactly like
    point's line (deeper lines above it are not part of it); blank lines at the end of the
    block are left out of `ii`; `iI` and `iJ` reach through blank lines to the line that is
    indented less; on a blank line the base is that line's own width, so on an empty line
    the block runs from the first line in column 0 to the last line that is not blank. A
    line is blank if it has only white space. A tab goes to the next multiple of eight
    columns.
  - **Paragraph and tag objects were added** because the add-ons are used with them
    (`gcap`, `glip=`, `dst`, `cst`) and EV-0010 had neither. A paragraph is a run of lines
    that are not empty, by the rule `{` and `}` already use (a line of blanks is not
    empty). `ap` adds the empty lines after, or else before. A tag object is the innermost
    `<name ...>` to `</name>` pair around point, matched by name with nesting; a tag that
    closes itself (`<br/>`) is not a pair, and a `>` inside a quoted attribute does not end
    a tag.
- **Departures from the package:**
  - The first line of the buffer. The package's loop stops when it arrives at the start of
    the buffer without looking at the line there, so `ii` from below never includes line 1
    and `dii` in a flat file leaves the first line. Here the first line is a line like any
    other.
  - The empty line after a final line break is not a blank line "after the block" for the
    `a` objects, so `dai` on the last block of a file does not also take the line break of
    the line before the block. In the package this follows from the same loop.
- **Edges I could not determine:** how evil's own `ip`, `ap`, `it` and `at` behave in
  every corner (counts on `ap` over several paragraphs, `it` with point on white space
  between tags, tags in comments). They were written from the documented behaviour, not
  checked against Emacs. The tag search looks 20,000 characters to either side of point and
  gives up after 400,000 steps.

## EV-0016 Align

- **Date:** 2026-11-15
- **Model:** evil-lion with `evil-lion-squeeze-spaces` on, its default.
- **Commands and keys:** `evil-lion-left` (`gl`), `evil-lion-right` (`gL`), in normal and
  visual state and after themselves.
- **Decision:**
  - `gl{motion}{char}` works on the whole lines the motion touches (the operator is
    linewise in the package). On each line every occurrence of the character is a column:
    the first occurrences are lined up, then the second ones, and so on. `gl` adds spaces
    before the occurrence so that the character lines up; `gL` adds them after it so that
    what follows lines up. Lines that have no such occurrence are left alone.
  - Before that, a run of two or more spaces where spaces would be added (before the
    character for `gl`, after it for `gL`) is cut to one, so aligning again after an edit
    can shrink a column.
  - Point stays on its character.
  - **`/`** reads a text to align on, ended by `RET` (`glip/:=RET`). An empty answer means
    the last text read, or `/` itself the first time, as in the package.
- **Departures from the package:**
  - **The task said** the first occurrence on each line is aligned and a count selects the
    Nth. The package aligns every occurrence, a count of 1 limits it to the first, and any
    other count is an error ("Only COUNT `1' is supported at the moment"). Here no count
    and a count of 1 do what the package does, and a count N above 1 aligns only the Nth
    occurrence on each line where the package refuses.
  - The count is not also given to the motion: `2glip,` is the second comma over one
    paragraph. evil would hand the count to both.
  - **`/` read a plain text, not a regular expression**, until the change below.
  - **`RET` as the character** asks align.el to align by the major mode's rules. There are
    no such rules here: the echo area says so and nothing changes.
  - `gL` does not add spaces after an occurrence that ends its line, so no blanks are left
    at the end of a line.
  - Columns are counted in characters. A tab or a double-width character counts as one,
    where Emacs counts display columns.
  - `gll` and `glgl` are the current line, on which there is nothing to line up.
- **Edges I could not determine:** align.el's handling of an occurrence at the very end of
  a line, of tabs before the character, and of lines where occurrences overlap. The
  behaviour here was derived from reading `evil-lion.el` and from what `align-region` is
  documented to do with the rule the package builds, not from running Emacs.
- **Changed (2026-11-15): `/` reads a regular expression.** `regex` came into the lock file
  with tree-sitter and the owner approved using it. As in `evil-lion--maybe-read-regex`:
  - The prompt is `Pattern [default]: `, the default being the last answer, or `/` the first
    time; an empty answer is the default. The answer is remembered even when it does not
    compile, as the package pushes it on its history before aligning.
  - The answer is an Emacs regular expression (the Reference Manual's syntax), translated
    for the `regex` crate by `align::emacs_regexp`: `\(…\)`, `\(?:…\)`, `\|`, `\{m,n\}`,
    bare `( ) | { }` as themselves, `^` and `$` as anchors only where Emacs takes them so,
    a leading `*` as itself, brackets with a backslash as an ordinary character and
    `[:class:]`, `\w`, `\W`, `\b`, `\B`, `\<`, `\>`, `\_<`, `\_>`, `` \` ``, `\'`, and the
    syntax classes `\s-` (and `\s `), `\sw`, `\s_`, `\s.`, `\s(`, `\s)`, `\s"` with their `\S`
    complements, approximated by Unicode classes since there is no syntax table.
    Backreferences, categories (`\c`) and `\=` are refused. A regular expression that does
    not compile leaves the text alone and says `Invalid regexp: "…"` in the echo area, as
    Emacs does (the reason is the crate's, not always Emacs's wording).
  - A character typed after `gl` is quoted (`regexp-quote` in the package), so `gl.` aligns
    on a full stop.
  - Each match is an occurrence: blanks go before the match (`gl`) or after it (`gL`), the
    same rule align.el is given (`\(\)` before or after the expression, spacing 0, repeat).
    Matches do not overlap; an empty match lines nothing up and is passed over. Matching
    is case-sensitive, as align.el binds `case-fold-search` to the rule's `case-fold`,
    which the package leaves unset.

## EV-0017 edom repeats held keys itself outside insert state

- **Date:** 2026-11-15
- **Context:** The owner wants a faster repeat for evil's keys, "edom only, not system wide":
  macOS repeats a held key at one rate for every application (System Settings, or
  `KeyRepeat` / `InitialKeyRepeat`), and edom passed those repeats on.
- **Decision:** While edom's repeat is on, evil is on and not in insert state, no prompt is
  open, and neither a web page nor a terminal's program takes the key
  (`Editor::repeats_held_key`), the shell drops the system's repeats of a held key and sends
  the chord again on its own timer (`shell/src/held.rs`): after the delay, then every
  interval, until the key comes up or the window loses the keyboard. It stops as soon as the
  editor no longer wants it repeated (a repeated key entered insert state, opened a prompt).
  A late wake-up sends one repeat, not a burst. Typing in insert state, terminals, web pages
  (whose held scroll keys scroll natively, WV-0017) and prompts keep the system's repeat.
- **Setting:** default 180 ms, then every 20 ms (macOS's fastest in System Settings is
  225 ms and 30 ms). Set it in `~/Library/Application Support/edom/init.rkt`, the user's init
  file, now loaded after edom's own when it exists:
  `(run-command "set-key-repeat" 150 15)`, or `(run-command "set-key-repeat" "off")`; with
  `--key-repeat 150,15` or `--key-repeat off`; or `M-x set-key-repeat` with no argument to
  see the current one. The flag wins over the init file, which wins over the default. The
  interval is at least 8 ms. Benches and test scripts keep the system's repeat.
- **Not verified:** with a real keyboard.

## EV-0018 Visual block

- **Date:** 2026-11-16
- **Context:** The owner asked for `C-v` in normal state ("ctrl+v should do visual line
  mode"). In vim and evil `C-v` is visual block and `V` is visual line, which edom already
  had. `C-v` was `scroll-up-command` from the Emacs layer, also in normal state.
- **Decision:** `C-v` (`evil-visual-block`, normal and visual state) is visual block, as in
  vim; `V` stays visual line. A new state, `EvilState::VisualBlock`, turns on the same layers
  as the other visual states. A block is lines `first..=last` and character columns
  `[left, right)` from the anchor's and point's columns (`Block`, `core/src/evil/mod.rs`);
  after `$` (the goal column at its end) it runs to the end of every line. Columns are characters, not display
  cells: a tab is one column. A line that ends before the block's left edge has no part in
  it.
- **Operators on a block:** `d`/`x` take the columns from every line; `y` copies them; the
  register then holds a block (one piece per line) and `p`/`P` put it back as a block at
  point's column, filling short lines with spaces and making lines past the end. `c` deletes
  and types on every line that reached the block. `I` inserts at the left edge on every line
  that reaches into the block (shorter lines are left alone); `A` appends after the right
  edge, filling short lines with spaces, or at every line's end after `$`. What is typed on
  the first line is copied to the others when insert state is left, in the same undo step,
  unless it holds a line break. `r` replaces every character, `~ u U` change case, `>`/`<`
  shift from the left edge, `o` goes to the opposite corner, `O` to the other corner on the
  same line. `gc`, `gl`, `S` act on the block's lines or characters as on a characterwise
  selection.
- **The same keys on the other visual states:** `I`/`A` before or after a characterwise
  selection, and at every selected line's first non-blank or end for a linewise one (as
  evil's `I`/`A` in visual line state); `r`, `~`, `u`, `U`, `>`, `<` (by the shift width,
  `:set sw`, 4 by default as `evil-shift-width`; a count shifts that many times), `p`/`P`
  replace the selection with the register, which then holds what was replaced.
- **Drawing:** a rectangle per line in buffers and in a terminal's view over its scrollback
  (`y` copies it); the mode line shows `VB` and `{lines}x{columns}B` (`x$B` after `$`).
- **Kept:** insert state keeps what `C-v` did there (`scroll-up-command`; edom has no quoted
  insert); with evil off `C-v` is `scroll-up-command`; pages (`page/normal` and `web/normal`)
  keep `C-v` as `scroll-up-command`, so visual block does not reach a page.

## EV-0019 The ex command line

- **Date:** 2026-11-16
- **Decision:** `:` (`evil-ex`, normal and visual state, terminals' normal state included)
  reads a line in the minibuffer with the prompt `:`. The line is a range, a name, `!` and
  an argument. Addresses are numbers (0 is before the first line), `.`, `$`, `'x` (any mark,
  `'<` `'>` included), `/pat/` and `?pat?` (the next or previous line matching, wrapping),
  each with `+n`/`-n`; `%` is all lines; `,` and `;` join two. From visual state the line
  starts as `'<,'>`; after a count `n`, as `.,.+(n-1)`. A range alone goes to its last line
  (a jump).
- **Names** are vim's, cut short as far as vim allows (`w`, `wa`, `sor`, `delm`), each
  standing for an edom command, so `M-x` and `describe-command` know them; the line hands
  the range, `!` and argument to the command (`ExState::call`). Unknown: `Not an editor
  command: …`. `RET` runs what is typed; `TAB` completes the command name, a file after `e`,
  `w`, `sp`, `vs`, `r`, `cd`, a buffer after `b` and `bd`; `<up>`/`<down>` (and `M-p`/`M-n`,
  which every prompt with a history has) walk the history; `ESC`, and `DEL` on an empty
  line, leave.
- **Commands:** `w` (`w file` writes a copy, or visits it from a buffer without a file;
  another existing file only with `!`; a range writes those lines), `update`, `q` (evil's
  `evil-quit`: close the window, or from the workspace's last quit through
  `save-buffers-kill-terminal`, which asks about unsaved changes; `q!` without asking),
  `wq`, `x`/`xit`/`exit` (write if modified, then quit), `wa`, `qa`/`qa!`, `wqa`/`xa`, `e
  file` (find-file), `e` (read the file again; refused with unsaved changes), `e!` (revert,
  one undo step), `r file` (below the line; `0r` above the first), `b name` (the name, or the
  only one containing it), `bn`, `bp`, `bd [name]` (asks for unsaved changes; `bd!` not),
  `ls`, `sp`/`vs [file]`, `new`, `vnew`, `enew`, `only`, `close`, `s/pat/rep/flags` and
  `%s`, `&`, `&&`, `g/pat/cmd`, `g!` and `v`, `normal keys`, `noh`, `sort [!] [i n u]`,
  `d`, `y`, `pu`, `j`, `m`, `t`/`co`, `>`, `<`, `set sw=n` (the only option; `wrap` and
  `number` do not exist in edom), `marks`, `delm`, `reg` (the kill ring: edom has the unnamed
  register only), `undo`, `redo`, `pwd`, `cd` (the buffer's directory, as Emacs's `cd`),
  `help name`, `!cmd`.
- **Substitute:** the pattern is an Emacs regular expression, as evil's is
  (`align::emacs_regexp`), matched line by line; smart case unless `i` or `I`. Flags `g`,
  `i`, `I`, `c` (asks y/n/a/q/l for each match, then replaces in one step), `n`, `e`. The
  replacement takes `&`, `\0`-`\9`, `\n`/`\r`, `\t`, `~`, `\u \l \U \L \E`. An empty pattern
  is the last substitute's, else the last search (literal). The whole command is one undo
  step.
- **Global:** the lines are marked first (buffer marks), then the command runs on each with
  point at its start; a command that deletes other marked lines can make the next run on
  the line that took their place. `:g/pat/normal keys` and `:normal` type their keys after
  the command line has finished, as `.` replays, each line and the whole as one undo step.
- **`:!cmd`** runs `/bin/sh -c cmd` in the buffer's directory through the process choke
  point, as code from that directory (`runs_code_from`): refused, and trust asked about,
  unless the directory is trusted. Its input is closed at once. A one-line output goes to the
  echo area, more to `*Shell Command Output*`. Filtering a range (`:{range}!`) and `:r !cmd`
  are not done.
- **Not done:** `:s` with vim's regular expression syntax (`\v`, `\d`), `\=` in replacements,
  registers named in `:d x`/`:y x` (ignored), `:k`, `:sav`, buffer numbers in `:b N`,
  `:cq`, the vim options other than `shiftwidth`.

## EV-0020 Marks and the jump list

- **Date:** 2026-11-16
- **Decision:** `m{a-z}` sets a mark of the buffer, `m{A-Z}` a global one (buffer and
  place). `'x` goes to the mark's line at its first non-blank, `` `x `` to the mark; both
  are motions (`'` linewise, `` ` `` exclusive), so `d'a` and ``y`b`` work, within the
  buffer. Marks are buffer marks (`Buffer::add_mark`): text inserted before one moves it,
  text inserted at it does not, deleting around it leaves it at the deletion's start.
- **Special marks:** `'` (where the latest jump started: `''` and ``` `` ``` go back, and are
  jumps themselves), `.` (where the last change was), `^` (where insert state was last left),
  `[` and `]` (the first and last character of the last change or yank), `<` and `>` (the
  last visual selection). `.`, `[`, `]` are set for every logged edit while evil is on.
  Numbered marks (`'0`) are not kept.
- **Jumps:** `G`, `gg`, `%`, `{`, `}`, searches (`/`, `?`, `n`, `N`), mark jumps and `:N`
  add the place they leave to a jump list of 100 places, one per line. `C-o`
  (`evil-jump-backward`) goes back along it, `C-i` (`evil-jump-forward`) forward again; both
  in evil's motion state. A page's own `C-o` (`browse-back`, `page/normal`) and helia's stay:
  their layers come before evil's. `TAB` is not bound: it would shadow `TAB` in the modes
  that bind it less specifically.
- **Global marks and files:** a global mark whose buffer is removed keeps the file's path,
  line and column, and jumping to it opens the file again (then the mark follows that buffer).
  A mark in a buffer without a file goes with it. The session keeps the global marks, by
  path, line and column, and each buffer's lowercase marks by position; restored global marks
  of files that are open follow their buffers at once. `:marks` lists them, `:delm a`,
  `:delm a-d`, `:delm A` and `:delm!` (every lowercase mark) delete them.

## EV-0021 Motions in `visual-line-mode`

- **Date:** 2026-11-16
- **Context:** The owner asked for soft wrapping (EN-0007). His evil has
  `evil-respect-visual-line-mode` behaviour in mind: `j` and `k` over what is on screen.
- **Decision:** in a buffer in `visual-line-mode`, `j`/`k` are `evil-next-visual-line` and
  `evil-previous-visual-line`: down and up a screen row, keeping a goal column counted in
  cells from the row's start (after `$`, the row's end), exclusive as evil declares them.
  `gj`/`gk` are then `evil-next-line`/`evil-previous-line`, by buffer lines, as evil swaps
  them. Elsewhere `gj`/`gk` are the visual-line motions, which without wrapping are `j`/`k`.
  `g0`/`g<home>` (`evil-beginning-of-visual-line`) and `g$`/`g<end>`
  (`evil-end-of-visual-line`, inclusive, a count goes rows down first) exist everywhere.
  `0`, `^` and `$` stay on buffer lines, as the owner asked (evil's option would move them to
  rows too); `dd`, `yy`, `cc` and every linewise operator stay on buffer lines.
- **After an operator** (amended 2026-11-18): `j` and `k` are `evil-next-line` and
  `evil-previous-line` again, linewise over buffer lines, and `gj`/`gk` the rows. As
  exclusive row motions `gqj` at the start of a line covered up to the next line's start,
  which is the current line only, so it filled one line where `gqip` filled both; `dj`
  likewise. Now `gqj`, `gqk`, `gq2j`, `dj` take the lines they span, as with the mode off.
  The owner asked for `gqj` to fill both lines; evil's own `evil-respect-visual-line-mode`
  keeps the row motions in operator state, so this is a departure from it. Test:
  `gq_with_j_and_k_fills_buffer_lines_in_visual_line_mode` (`core/tests/fill.rs`).
- **How:** three keymap layers, `visual-line/normal`, `visual-line/operator` and
  `visual-line/visual` (precedence 205, above evil's motion layer), bind `j`, `k`, `gj`, `gk`
  and are enabled in each buffer in the mode. A layer whose name ends in an input state
  applies only in that state, so insert state and `--emacs` are untouched, and `describe-key`
  says which command `j` runs in that buffer. With evil off, `C-n`/`C-p` move by rows in the
  mode, as Emacs's `line-move-visual` does; `C-a`/`C-e` stay on lines (Emacs's mode moves
  them to rows; not done).
- **Scrolling:** `C-d`/`C-u`, `C-v`/`M-v` and the scroll-line commands move the view and
  point by rows; the wheel and the trackpad scroll rows (EN-0007).
- **Block selections** are buffer columns (EV-0018), whatever rows they are shown on.

## EV-0022 Filling: `auto-fill-mode`, `fill-paragraph`, `gq` and `gw`

- **Date:** 2026-11-16
- **Context:** The owner asked for "auto fill mode" (`SPC c t f` in his Emacs; his
  `markdown-mode` turns it on).
- **The fill column** is per buffer, 70 unless set (Emacs's default): `set-fill-column`
  (`C-x f`) sets it to the prefix argument, or to point's column without one.
- **The fill prefix** of a line (`core/src/fill.rs`): its indentation; then the start of a
  line comment of the buffer's comment syntax (EV-0014), repeated or with `!` (`;;`, `///`,
  `//!`), and the blanks after it; in a buffer whose syntax is not known, any of `//`, `#`,
  `;`, `--`, `%`; none when its comments are blocks. In prose (Markdown, Typst, text) a list
  item's marker (`- `, `* `, `+ `, `1. `, `2) `) is the first line's prefix and its
  continuation lines are indented to the item's text.
- **`auto-fill-mode`:** after a space or a newline is typed (`self-insert-command`,
  `newline`), if the line it ends reaches past the fill column (blanks at its end not
  counted), the blanks before the last word that still ends within the column become a line
  break and the prefix; if the first word alone is too long, the blanks after it. The new
  line is filled the same way while it is too long. Blanks that run to what was typed are not
  a place to break, so a long word typed at the end of a line is left alone. The break is an
  edit of the same command, so it is in the key's undo step: in evil the whole visit to
  insert state is one step and one `u` takes back the text and its breaks together, as evil
  does; with evil off, one undo takes back the space and its break. Only typed spaces and
  newlines fill (Emacs's `auto-fill-chars`); pasted text is not filled.
- **`fill-paragraph` (`M-q`):** the paragraph at point (lines that are not blank after their
  prefix, all comments or all not, a list item starting a new one) is filled: its words are
  packed at the fill column with one blank between them and two after a sentence's end that
  had two or ended a line (`sentence-end-double-space`, on in Emacs); the first line keeps
  its own prefix and the others take the second line's (Emacs's adaptive fill). Point stays
  on its text. On a blank line nothing happens (Emacs would fill the next paragraph).
- **`gq{motion}`** (`evil-fill-and-move`) fills the paragraphs of the lines the motion
  touches and goes to the first non-blank of the last line filled; **`gw{motion}`**
  (`evil-fill`) keeps point on its text. Both work on a visual selection. `gqq` and `gww`
  fill the current line (or `count` lines): `q` is `evil-fill-and-move` in operator-pending
  state, and `w` typed after `gw` stands for the lines, as typing an operator's last key
  again does in evil.
- **Toggles:** `auto-fill-mode` and `visual-line-mode` (EN-0007) say "Auto-Fill mode
  enabled in current buffer" and so on, as Emacs does; a prefix argument turns them on
  (positive) or off. `SPC c t f` and `SPC c t v`, as in the owner's keybinds.el.
- **Not done:** justification, `fill-region` as a command of its own, filling of block
  comments (`/* */`), `comment-auto-fill-only-comments`, `adaptive-fill-regexp` beyond the
  prefixes above, `gq` on a block selection as a block.

## EV-0023 A held key is not repeated after its press changed the state

- **Date:** 2026-11-16
- **Context:** In the app, `:w` seemed never to save: "(No changes need to be saved)". It
  did save. The `RET` that ran `:w` closed the prompt, and the shell then asked whether to
  repeat `RET` while it was held (EV-0017): in normal state, yes. A `RET` held past the
  180 ms delay went on as `evil-ret` every 20 ms, moving point down and clearing "Wrote ...",
  so the second `:w` was the one whose message showed. The same repeat made visual block
  and visual line misbehave: `C-v` or `V` held past the delay toggled the state off and on,
  so the `I` or `A` that followed often ran in normal state. A held shifted key could also
  repeat until the next key press: its release was compared as a chord, and with Shift let
  go first `V` comes up as `v` and `:` as `;`. Script runs never saw any of this: they have
  no key repeat and feed chords without holding them.
- **Decision:** the shell takes the editor's `RepeatContext` (evil state, whether a prompt
  is open, the current buffer) before handling a press, and repeats the key only if the
  press left it unchanged (`Editor::held_key_repeat`), checked again before each repeat.
  Motions, `x`, `u`, `p` and the like still repeat; `V`, `v`, `C-v`, `ESC`, `:`, `i`, `RET`
  that closes a prompt, and any key that switches buffers do not. A held key is released by
  its physical key (winit's `PhysicalKey`), and by chord only when there is none.
- **Also:** a command run by another no longer clears the message the first one set, so
  `:x` and `:wq` keep "Wrote ..." after closing the window.
- **Tests:** `core/tests/key_repeat.rs`, `shell/src/held.rs`; windowed, with the new script
  steps `hold` and `lift` (a key pressed as a typed one is, through the shell's repeat):
  `visual_insert_in_the_window` (`V j I`, `C-v j j I`, `C-v j j $ A`, a held `V`, a held
  `RET` that ran `:w`) and `saving_from_ex_and_save_buffer_in_the_window` (`:w`, `:update`,
  `:x`, `:wq`, `C-x C-s`, with a split and after `SPC .`). Without the fix the held `RET`
  case fails with the message gone, as the owner saw.
- **Not verified:** on a real keyboard. If `:w` still says "(No changes need to be saved)"
  with unsaved changes, `SPC h e` (`*Messages*`) shows what was said before it.

## EV-0028 evil-tex in LaTeX buffers: text objects, toggles, motions

- **Date:** 2026-11-16
- **Context:** the owner's `tex.el` turns `evil-tex-mode` on in `LaTeX-mode`, with
  evil-tex's defaults (installed: evil-tex 20230715). edom had LaTeX highlighting
  (tree-sitter) and nothing else for it.
- **Decision:** a buffer whose language is LaTeX (`.tex`, `.sty`, `.cls`, `.ltx`, `.dtx`, or
  `set_buffer_language`) is in evil-tex-mode: four layers enabled in the buffer
  (`evil-tex` in every state, `evil-tex/normal`, `evil-tex/visual`, `evil-tex/operator`), at
  precedence 220, above evil's state layers. The objects are found by searching the text
  as evil-tex does (`core/src/evil/tex.rs`), not from the tree-sitter tree: a document being
  typed is rarely well formed, and evil-tex's choices (the closest of several kinds of math
  or delimiter) are about text, not syntax.
  - Text objects after `i`/`a` in visual and operator state: `e` environment (inner leaves
    out the line end after `\begin{…}` and its arguments, and the one before `\end`), `c`
    command with its `{}`/`[]` arguments, `m` math (`\(…\)`, `\[…\]` or `$…$`, the closest
    by `evil-tex--delim-compare`), `d` delimiters (six kinds, bare or with `\left`, `\bigl`
    and the other sizes; the sized one wins over the bare one inside it), `S` section (to
    the next heading as important), `^` and `_` scripts, `q` and `Q` LaTeX quotes.
  - `]]` and `[[`: the next and previous heading, as motions (counts, `d]]`). `M-n`:
    `evil-tex-brace-movement`.
  - `m` (`evil-tex-set-marker-or-toggle`, evil-tex's `evil-tex-dispath-t`): `t` then `d`,
    `e`, `m`, `M` or `c` toggles; any other character sets that mark as evil's `m`. Each
    toggle is also a command of its own (`evil-tex-toggle-delim`, `-env`, `-math`,
    `-math-align`, `-command`) and one undo step.
- **Different:** `mtd` on `\bigl(…\bigr)` gives `(…)`, as evil-tex's docstring says; its
  code takes off `\big` and leaves `l(`.
- **Left out:** `iT`/`aT` (table cells) and `mtS` (rename a section, which reads the new
  name in the minibuffer); the which-key popups of the toggle and surround maps (the echo
  area lists the keys instead). evil-tex has no `i$`: `im` covers `$…$`.

## EV-0029 Surround with evil-tex's pairs

- **Date:** 2026-11-16
- **Decision:** in an evil-tex buffer, `ys`, visual `S`, `cs` (the new pair) know evil-tex's
  `evil-tex-surround-delimiters`: `m` `\(…\)`, `M` `\[…\]`, `q`, `Q`, `^` `^{…}`, `_`, `T`
  `&…&`; `c` reads a command's name (`\name{…}`; `csc` on a command without arguments,
  `\epsilon`, keeps none, as `evil-tex--last-command-empty` does); `e` reads a key of the
  env map (`e` equation, `a` align, `x` a name read, `t` then a theorem key, the 31 entries of
  `evil-tex-env-map`), the environment on lines of its own (`evil-tex-include-newlines-in-envs`);
  `d` the delimiter map (`p` `\left(`, `P` `(`, …); `;` the accent map (`^` `\hat{…}`, `b`
  `\textbf` or `\mathbf` in math, `0`-`3` the styles). `ds` and `cs` (the old pair) take
  evil-tex's text objects for `e` `c` `m` `d` `S` `^` `_` `q` `Q`, as
  `evil-surround-local-*-text-object-map-list` does; other characters keep their usual pairs.
- **In math** (for the accent map's styles) is approximated: inside a math object, or in an
  environment of displayed math (`equation`, `align`, `gather`, … and their starred forms).
  AUCTeX's `texmathp` knows more environments and macros.
- **Tests (EV-0028 and EV-0029):** `core/src/evil/tex.rs` (each object, the toggles, on
  samples), `core/tests/evil_tex.rs` (keys: operators and visual state on each object, the
  motions and `M-n`, the toggles and `m` still setting marks, undo, every surround pair,
  `.tex` files getting the mode and `describe-key` saying so).

## EV-0030 Evil is defined from the start and turned on by `evil-mode`

- **Date:** 2026-11-20
- **Replaces:** EV-0001's "`Editor::new()` is unchanged: no evil commands".
- **Decision:** `Editor::new()` installs evil, off: its commands and layers exist, its
  layers are enabled nowhere, and typing inserts. `evil-mode` (decision 0143) turns it on and
  off at run time; `set_evil` stays the front end's and the tests' call. Bench runs still
  leave it off.

## EV-0031 The leader key, the localleader, and the leader without evil

- **Date:** 2026-11-20
- **Decision:** decision 0142. An `evil-leader-key` other than `SPC` turns the layer
  `evil-leader` off and the layer `evil-leader-key` (at the leader's precedence) on, which
  binds that key to the leader map; `SPC` is then `evil-forward-char` again. The leader map
  is also under `evil-leader-alt-key` (`C-c SPC`) in the global map and in a terminal's
  insert state. Modes get `NAME/localleader` maps under `evil-localleader-key` (`SPC m`) in
  normal and visual state and under `evil-localleader-alt-key` (`C-c SPC m`) in their own
  layer. Neither leader layer takes part while an operator waits.

## EV-0032 The case and shift operators in normal state

- **Date:** 2026-11-21
- **Context:** Vim's `gu`, `gU`, `g~` and normal-state `>`, `<` are operators; edom had only
  their visual forms (`u`, `U`, `~`, `>`, `<`) and `:>`/`:<` (EV-0010).
- **Decision:** the visual commands are the operators, as in Emacs's evil, where
  `evil-downcase`, `evil-upcase`, `evil-invert-case`, `evil-shift-right` and
  `evil-shift-left` are operators bound to `u`/`gu` and so on. With a selection they act on
  it as before; without one they wait for a motion or text object like `=` and `gq`. The
  operator layer binds their last key (`u`, `U`, `~`, `>`, `<`) and the whole key (`g u`)
  so that `guu`, `gugu`, `gUU`, `g~~`, `>>` and `<<` act on lines, a count that many.
  The case operators leave point at the start of what they changed, as evil does; the
  shift operators shift once by the shift width and leave point on the first line's first
  non-blank, and do not shift blank lines right, as the visual and ex forms do. `.` repeats
  them like any normal-state change.
- **Alternatives:** separate commands for the normal-state keys (two names for one
  operation, and `describe-key` on `gu` and visual `u` would differ); a count on `>>` that
  multiplies the width (Vim's count is lines).

## EV-0033 `q` and `@` are Emacs's keyboard macros

- **Date:** 2026-11-23
- **Decision:** decision 0173. `q` reads a register's name (a character read, as `m`),
  or ends a recording; `@` reads one, with a count; `@@` plays the last register. The
  registers hold macros only, not text (EV-0010's "no named registers" stands for text).
  `:normal @a` plays inline.

## EV-0034 Vim's registers: one store for text and macros

- **Date:** 2026-11-23
- **Context:** the owner asked for registers with text and `@` on them. EV-0033 kept
  macros in registers of their own; EV-0010 had no named registers at all.
- **Decision:** Vim's registers (spec/input/evil.md R110 to R128) in
  `core/src/evil/registers.rs`. The unnamed register stays the kill ring's newest entry,
  as evil's is, so Emacs's kills, `C-y`, the pasteboard and `p` keep sharing it; `0`,
  `1`-`9`, `-`, `a`-`z` (upper case appends), `_`, and the read-only `.`, `:`, `%`, `#`,
  `/` are kept beside it; `+` and `*` are the pasteboard as the front end last reported
  it, so no read waits on another application (emacs-editing R97). `q` stores a macro as
  text in Vim's key notation (`<Esc>`, `<C-a>`, `<lt>`), read back losslessly, so a macro
  is put, edited and yanked like any text, and `@` plays any register's text; `@:` runs
  the last ex line. Only the owner's commands write a register other than the unnamed
  one (`"` and `C-r` are not edits-only): a client's deletes stay in the kill ring and
  `@"` refuses a client's kill, so nothing a client wrote is typed as the owner's keys.
- **Alternatives:** registers apart from the kill ring (the unnamed register would no
  longer be what `C-y` yanks, unlike evil); Emacs's `format-kbd-macro` words as the text
  (not Vim's, and `"ap` of a macro would not read as Vim users expect); the expression
  register `=` through the Lisp runtime (its answer comes after the command; left out,
  `M-:` and `evil-set-register` instead); persisting registers (`evil-registers-persist`;
  left out, as Vim without viminfo).

## EV-0035 `.` as Vim's: steps, one count, visual extents, Lisp commands through the macro player

- **Date:** 2026-11-23
- **Context:** the owner asked to be able to use `.`. EV-0008 replayed the keys of a change
  inside the core: a count inside the keys stayed (`d2w` then `3.` deleted six words),
  `3ix` inserted once, a visual change or one that ran a Lisp command was not repeated, a
  `C-r` typed again read the register as it was by then, and `.` inside `:normal` did
  nothing (`:normal` set the flag that stops a replay from replaying).
- **Decision:** a change is recorded as Vim records its redo buffer
  (`core/src/evil/repeat.rs`, spec/input/evil.md R80, R81, R129 to R137):
  - steps: the keys typed; the digits typed as counts in normal state folded into one
    count, their product, which a count to `.` replaces; and, in insert state, what a
    command declared `Change` did around point (`C-r`'s register, `yank`, a completion's
    acceptance), made again relative to point rather than typed (evil's
    `evil-declare-change-repeat`; `Ignore` is `evil-declare-ignore-repeat`, for asking
    for completions);
  - for a visual change, the extent the operator saw (characters, lines and last column,
    lines, a block and `$`) and the keys from the operator on: `.` selects as much from
    point and types them (Vim's `visual-repeat`);
  - a unit goes on through visual state and into a prompt its keys opened (the answer is
    typed again), not into a password prompt or a question only the owner answers;
  - a unit that ran an owner's Lisp command (not `external`, not a guarded package's)
    waits until an edit of an invoke its keys started is in the log (the host tells the
    core the invoke a key started, `Editor::evil_lisp_invoked`), then is the last change.
    Its `.` plays the keys as a keyboard macro (decision 0173): the session runs the Lisp
    command and the keys after it wait, external commands are asked about, a password
    prompt stops it.
  Inserts with a count put the text again on `ESC` (`3ix`, `2o`, `2R`); `R` is replace
  state; `C-w` stops once where the text typed began; visual `J` joins; `:normal`'s keys
  are recorded line by line and `.` runs inside it. Point after leaving insert state stays
  `evil-move-cursor-back nil` (EV-0006): the tests are Vim's results with that one change.
- **Alternatives:** recording a Lisp command as its invocation (name, prefix, arguments)
  and invoking it directly (simpler for one command, but the keys around it, an insert
  that ran it, would need the same waiting, which the macro player already has); typing
  `C-r` and completions again as keys (what EV-0008 did: the register or the candidates
  may have changed, and Vim records the text); repeating visual changes by their keys
  (`ve` then `.` would cover the next word, not as many characters, unlike Vim); asking a
  prompt's question again on `.` (evil does for some commands; the owner's commands that
  ask and edit are external and are not repeated anyway, so typing the answer again only
  matters for edom's own, whose answer is what was meant).
- **Limits:** a Lisp command's edits are their own undo step (R7), so `.` of such a change
  can be two steps; within `:normal` such a change stops at the Lisp command (R82); in it
  a `C-r` or completion is typed again as keys; `"1p` then `.` does not step to `"2p`.


## EV-0036 Text the system types: the input methods on only where text is typed

- **Date:** 2026-11-24
- **Context:** `spec/input/keymaps.md` D-IME1: Dictation, the Character Viewer's emoji
  (Control-Command-Space, fn-E) and the accent menu of a held letter reach an application
  through `NSTextInputClient`, which winit passes on only with its IME on, and R74 kept it
  off everywhere, so their text went nowhere.
- **Decision:** the shell turns winit's IME on in its windows only while text the system
  types would be taken where the keyboard is (`Editor::system_text_taken`: a terminal
  with the keyboard, or a buffer or prompt in insert state or with evil off), and off in
  normal state, so that a held `l` there still repeats instead of opening the accent menu.
  A commit goes to a terminal's program as its bytes, or comes back as the keys that type
  it, which the shell sends through its usual key path (input methods, remaps and Lisp
  commands see them); in normal state it is refused with `System text input is not
  supported here`, never read as commands. Marked text is shown in the echo area. The
  accent menu takes the letter already typed as its marked text: a composition that starts
  as just the letter of the key still held, over that letter, deletes it at the commit.
  winit drops text inserted with no marked text and no key press (the Character Viewer;
  Dictation when it does not compose); the glue replaces the view class's
  `insertText:replacementRange:` and `keyDown:` with functions that call winit's own but
  keep such text for the shell.
- **Alternatives:** the IME on everywhere (the accent menu in normal state, and system
  repeats replaced by it); typing system text in normal state as keys (dictated "dd"
  would delete a line); a subclass of winit's view (winit makes it); waiting for a winit
  release that passes on text without marked text.
- **Limits:** the press-and-hold and Dictation paths are not driven by a test (no test can
  hold a key in a hidden window), only the Character Viewer's through `insertText:`;
  marked text is in the echo area, not drawn at point; system text is not recorded into a
  keyboard macro.
- **Tested:** `core/tests/system_text.rs`, `core/tests/terminal.rs::system_text_goes_to_the_program_of_the_terminal_with_the_keyboard`,
  `shell/tests/web.rs::text_the_system_inserts_is_typed_in_insert_state_and_refused_in_normal_state`
  (windowed, invisible).
## EV-0037 The expression register evaluates in the owner's control Lisp

- **Date:** 2026-11-24
- **Context:** spec/input/evil.md §10 listed no `=` register: evaluating needs the Lisp
  runtime, which answers after the command, and `@=` and `C-r =` failed.
- **Decision:** `"=` before `p`/`P`, `@=` and `C-r =` (insert state and prompts) read an
  expression in an owner-only prompt `=` (no typed-ahead delay: the owner's key opened
  it) and hand it to the Lisp command `control-eval-register` with a random number, as
  `eval-expression` hands its text to `control-eval`: one invoke under the invoke budget,
  off the editor's thread. The Lisp evaluates as `M-:` does, prints the value as text
  (at most 64 KiB) and answers with `evil-expression-value` and the number; the core
  puts, inserts or types it then. Only the owner's keys reach it; a value for a forgotten
  (C-g) or stale (10 s) expression is dropped. `C-r =` in a prompt borrows the prompt's
  line, since edom has no nested prompts.
- **Alternatives:** a synchronous query that blocks the editor until Lisp answers
  (invariant 5); the invoke's `done` carrying the value (a protocol change for one
  feature; `run-command` already returns values to the core this way, as
  `describe-variable` does); Vimscript-like expressions in Rust (a second language).
- **Tested:** `core/tests/evil_expression.rs`, `tests/integration/tests/eval.rs::the_expression_register_evaluates_in_the_control_lisp`,
  `lisp/init/tests/eval-test.rkt`.


## EV-0038 `.` and the registers, seventh hardening pass: no copy of a password, the class checked as keys are typed again

- **Context:** the seventh pass (spec/input/evil.md R138 to R143) found that a password
  manager's item put with `C-r +` was kept by the `.` register and by `.` itself, that `+`
  kept it after it was put, buried or cleared, that an inline `.` ran an external command
  its keys were bound to where it was typed, that `DEL` in replace state allocated per
  count, and that a unit took whatever invoke started next.
- **Decision:** the kill ring counts the puts of marked items; a key that put one is
  recorded as its keys and the insert visit leaves the `.` register as it was. `+` and
  `*` forget a marked item once it is put, buried, or the pasteboard is emptied, which the
  front end now reports (as empty text). While an inline `.` types a key, an external or
  guarded package's command stops the replay after the keys before it, saying where, as a
  macro's inline playback does. `DEL` in replace state costs what was typed over. A unit
  takes an invoke only of its key's Lisp command, not remote control's, and forgets its
  invokes when the runtimes are dropped.
- **Alternatives:** not recording a change that put a password at all (Vim users expect
  `.` after `C-r +` to repeat the insert; typing the keys again gives nothing once the
  item is gone, which is the same for a password and right for other items); asking
  before the external command, as a scheduled macro does (an inline `.` cannot wait for an
  answer: `:normal` and the rest of the keys run there and then); matching invokes by a
  token the session hands back (the host would need to carry it through every invoke; the
  command's name and the principal are enough for what is left, a timer starting the same
  command first).

## EV-0039 Block inserts as evil's: the keys typed again on every line

- **Date:** 2026-11-25
- **Context:** the owner: "multiline edits with visual line or block mode still don't
  work": `C-v` ... `I`/`A`, `V` ... `I`/`A`, and `C-v` down a column of indentation, `I`,
  `DEL DEL`, `ESC`, which should delete two characters before the column on every line.
  The block insert copied the text between a mark where typing began and point, on the
  first line, when insert state was left, and only when point was still after that mark,
  on the same line, with no line break typed. So a `DEL` (or `C-w`) that reached before
  the column copied nothing at all, and neither did a correction that backed up past where
  typing began, a move left of it (an arrow, `C-o` and a motion), or a line break (`RET`,
  an auto-fill); `I` skipped a line that ended exactly at the column, and `I`/`A` on lines
  skipped an empty last line.
- **Investigation (on main at ec3797dd, before the fix):** plain typing then `ESC`
  reached every line by every route the app has: keys as winit reports them through
  `chord_from_key` and committed system text through the app's `type_system_text`
  (`shell/src/keys.rs`); a session with the Lisp runtime and the owner's configuration
  (`EDOM_OWNER_CONFIG`), pumped between keys, in `.txt`, `.md`, `.rs`, `.typ`, `.el` and
  `.rkt` files (`tests/integration/tests/owner_config.rs`); and the invisible window with
  the runtime and his configuration loaded (`--lisp --init-home`, his `s-f` bound), keys
  typed one at a time and text inserted through the view's `insertText:`
  (`shell/tests/web.rs`). Only the deletion case failed in each. The input methods'
  path is not the cause; what the owner saw is taken to be the cases above (a correction
  or deletion before the column being the likeliest), which typing the keys again on each
  line covers whatever the route.
- **Decision:** as evil's `evil-cleanup-insert-state` does over `evil-insert-vcount`, the
  keys typed in the insert are recorded (as `.` records them: a command declared a change
  repeat as its edit around point, an ignored one not at all; evil-repeat.el records keys
  by default and `DEL`'s command has no `:repeat change`), and when insert state is left
  they are typed again on each other line, point first put at its column (`I`, `c`), at
  the right edge with short lines padded (`A`), at the first non-blank (`I` on lines) or
  at the end (`A` on lines, after `$`). Each other line's start is marked when the insert
  begins, so a line break typed on the first line (or on any) does not shift the others. The copies are typed once the command that left
  insert state has finished (`evil_after_command`, as `:normal` and `.` are), into the
  insert's undo group, not recorded for `.` nor into a keyboard macro; `3I` types the
  text three times on every line, as `evil-insert-count`. `I` on a block skips a line
  whose end is before the edge, as evil's `evil-insert-skip-empty-lines` (`>=`), which
  evil binds per command; no setting is offered. A key that ran a Lisp command cannot be
  typed again while the core waits for nothing: then what the insert did to the first
  line, relative to where it began, is made on each line. A linewise selection now
  reaches its last line when that line is empty.
- **Alternatives:** keeping Vim's copy of the inserted text and adding the deletions
  before the column as a special case (what the owner asked for is evil's behaviour, and
  `C-w` deletes a different word on each line, which only typing the keys again gets
  right); always copying the net change of the first line (simple and route-independent,
  but `C-w`, `C-u`-style and completion keys would delete or insert the first line's
  amount everywhere); typing the copies inside the `ESC` command (nested key dispatch in a
  running command; `.` and `:normal` already type keys after their command).
- **Limits:** columns are characters, not display cells (R97); a `DEL` at the start of a
  blank line on a linewise `I` joins it to the line before, as evil's does.
- **Tested:** `core/tests/evil_block.rs` (R44, R157 to R160), and
  `shell/src/keys.rs::tests::block_and_linewise_inserts_typed_as_the_app_gets_them`: keys
  as winit reports them and the system's committed text, through the app's own loop;
  `tests/integration/tests/owner_config.rs::block_and_linewise_inserts_reach_every_line_with_the_runtime`;
  `shell/tests/web.rs::block_and_linewise_inserts_with_lisp_in_the_window` (invisible
  window, `just test-web`). Each failed on main before the fix in the deletion case.
