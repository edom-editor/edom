# Emacs editing

## 1. Scope

This part is edom's editing without evil, as the Emacs manual describes it: the mark, the
mark ring and the region; `transient-mark-mode`; killing, the kill ring, yanking and
`yank-pop` (and how kills reach the system clipboard); motion by words, balanced
expressions (sexps) and paragraphs; the case commands; transposing and whitespace
commands; `query-replace` and the replace commands with every answer key; filling
(`fill-paragraph`, `fill-region`, `auto-fill-mode`, `fill-column`, `set-fill-column`);
and `comment-dwim`.

It does not cover evil's operators, registers and visual states (spec/evil.md), which share
the selection and kill ring described here; key lookup (spec/keymaps.md; the keys named
below are the defaults in `global`, listed in `docs/reference/keys.md`); the prefix
argument's syntax (spec/commands.md); or character motion, line motion and scrolling, which
are plain commands of `core/src/editor.rs` not specified here.

## 2. Terms

- **Position**: an offset in a buffer's text, in characters (Unicode scalar values), 0 at
  the start; the end is the buffer's length.
- **Word character**: a character for which Rust's `char::is_alphanumeric` is true. `_` and
  punctuation separate words.
- **Symbol character**: any character that is not whitespace and not one of `( ) [ ] { } " '
  ;`.
- **Mark**: a position of a buffer that moves with the buffer's edits as point does; unset
  until something sets it.
- **Region**: the text `[min(point, mark), max(point, mark))`.
- **Active**: a flag of the mark. The region is *active* when the mark is set and active.
- **Kill ring**: an ordered list of strings, newest last. Each entry has how it came
  (copied, deleted, from the pasteboard, marked, remote control's) and when (seconds since
  1970, editor's clock).
- **Empty line**: a line with no characters (start equals end). A **blank line for filling**
  is one with nothing but spaces and tabs after its fill prefix.
- **Columns**: display cells, with a tab advancing to the next multiple of `TAB_WIDTH` and
  other characters counting `char_cells` (wide characters 2).
- **N**: the prefix argument, 1 when there is none.

## 3. Interface

### Commands

| Command | Effect | Keys | Rules |
|---|---|---|---|
| `set-mark-command` | local | `C-SPC`, `C-@` | R1 to R4 |
| `exchange-point-and-mark` | local | `C-x C-x` | R5 |
| `mark-whole-buffer` | local | `C-x h` | R6 |
| `mark-word` | local | `M-@` | R7 |
| `beginning-of-buffer`, `end-of-buffer` | local | `M-<`, `M->` | R8 |
| `transient-mark-mode` | local | none | R10, R11 (a global minor mode, on by default) |
| `kill-region` | reversible | `C-w` | R20 |
| `kill-ring-save` | local | `M-w` | R21 |
| `kill-line` | reversible | `C-k` | R22 |
| `kill-whole-line` | reversible | none (Emacs's `C-S-backspace`) | R75 |
| `kill-word`, `backward-kill-word` | reversible | `M-d`; `M-DEL`, `C-DEL` | R23 |
| `evil-delete-backward-word` | reversible | `C-w` in `evil-insert` | R23 |
| `zap-to-char` | reversible | `M-z` | R24 |
| `yank` | reversible | `C-y` | R25 |
| `yank-pop` | reversible | `M-y` | R26 |
| `yank-from-kill-ring` | reversible | none | R27 |
| `set-clipboard-yanks-only` | local | none | R29 |
| `forward-word`, `backward-word` | local | `M-f`, `M-b` | R30 |
| `forward-sexp`, `backward-sexp` | local | `C-M-f`, `C-M-b` | R31, R32 |
| `forward-paragraph`, `backward-paragraph` | local | `M-}`, `M-{` | R33 |
| `back-to-indentation` | local | `M-m` | R34 |
| `upcase-word`, `downcase-word`, `capitalize-word` | reversible | `M-u`, `M-l`, `M-c` | R40 |
| `upcase-region`, `downcase-region`, `capitalize-region` | reversible | `C-x C-u`, `C-x C-l`, none | R41 |
| `transpose-chars`, `transpose-words` | reversible | `C-t`, `M-t` | R43, R44 |
| `just-one-space`, `delete-horizontal-space` | reversible | `M-SPC`, `M-\` | R45 |
| `open-line` | reversible | `C-o` | R46 |
| `query-replace`, `query-replace-regexp` | reversible | `M-%`, `C-M-%` | R50 to R58, R74, R77 |
| `replace-string`, `replace-regexp` | reversible | none | R59, R74 |
| `query-replace-act`, `-skip`, `-automatic`, `-act-and-exit`, `-exit`, `-help` | reversible, local, reversible, reversible, local, local | in `query-replace-map` | R54, R76 |
| `query-replace-act-and-show`, `query-replace-backup` | reversible, local | `,`, `^` in `query-replace-map` | R54a |
| `fill-paragraph` | reversible | `M-q` | R61 to R66, R78 |
| `fill-region` | reversible | none | R67, R78 |
| `auto-fill-mode` | local | none | R68 (buffer minor mode, lighter ` Fill`) |
| `set-fill-column` | local | `C-x f` | R60 |
| `comment-dwim` | reversible | `M-;` | R70 to R72 |

### Settings

| Setting | Type | Default | Notes |
|---|---|---|---|
| `fill-column` | integer, at least 1 | 70 | buffer-local allowed (`setq-local`, `set-fill-column`) |
| `clipboard-yanks-only` | boolean or `auto` | `auto` | R29 |
| `kill-ring-max` | integer | 120 | R73 |
| `comment-syntax` | string | unset | buffer-local; set by `set-comment-syntax` (spec/evil.md) |
| `transient-mark-mode`, `auto-fill-mode` | boolean | `#t`, `#f` | the modes' settings (spec/settings-hooks-modes.md) |

### Rust (`edom_core::Editor`)

`mark(buffer)`, `mark_active(buffer)`, `mark_ring(buffer)` (newest first), `push_mark(buffer,
pos, activate)`, `activate_mark`, `deactivate_mark`, `region_bounds(buffer)`,
`use_region_p(buffer)`, `transient_mark_mode()`, `last_command()`, `kill_new(text)`,
`clipboard_arrived(text)`, `clipboard_arrived_marked(text, marked)`, `clipboard_write()`,
`query_replacing()`, `query_replace_match()`, `fill_column(buffer)`, `set_fill_column`,
`auto_fill(buffer)`, `set_auto_fill`, `comment_syntax(buffer)`, `set_comment_syntax`.

Lisp sees the region through the `region` query (`docs/reference/protocol.md` section 7).

## 4. Behaviour

Rules are numbered in groups of ten by topic; a number skipped between groups was never
used.

### The mark and the region

- **R1.** `set-mark-command` with no prefix argument MUST set the mark at point, pushing
  the previous mark onto the mark ring, activate it, and say `Mark set`.
- **R2.** `set-mark-command` run again right after itself (the last command was
  `set-mark-command`), with the mark active and at point, MUST deactivate the mark, leave it
  set, and say `Mark deactivated`.
- **R3.** `set-mark-command` with a prefix argument MUST move point to the mark, deactivate
  it, move the mark to the far end of the ring and make the newest earlier mark the mark, so
  that repeating it visits the earlier marks in turn. Without a mark it MUST fail with
  `bad-input` (`No mark set in this buffer`).
- **R4.** The mark ring MUST keep at most 16 earlier marks (`MARK_RING_MAX`); pushing a
  seventeenth drops the oldest. In evil's normal state `set-mark-command` MUST start a
  characterwise visual selection, and in a visual state end it (spec/evil.md).
- **R5.** `exchange-point-and-mark` MUST put point at the mark and the mark at point, and
  activate the mark unless a prefix argument was given. Without a mark it MUST fail with
  `bad-input` (`No mark set in this buffer`). In visual state it MUST go to the selection's
  other end instead.
- **R6.** `mark-whole-buffer` MUST push a mark at the end of the buffer, activate it and put
  point at 0; in evil's normal or visual state it MUST run `select-whole-buffer` instead.
- **R7.** `mark-word` MUST push and activate a mark N words from point (R30's motion, before
  point for a negative N), leaving point. When the mark is active and either the last
  command was `mark-word` or the region is active and not empty, it MUST instead move the
  existing mark N words further from where it is.
- **R8.** `beginning-of-buffer` and `end-of-buffer` MUST push an inactive mark at point
  before moving, unless the region is active or evil is in a state other than insert.
- **R9.** `region_bounds` MUST fail with `bad-input` and the message `The mark is not set
  now, so there is no region` when the buffer has no mark. The region commands (R20, R21,
  R41) MUST act on the region whether or not it is active.

### transient-mark-mode

- **R10.** With `transient-mark-mode` on, the region MUST be shown as the selection only
  while active; it MUST be deactivated by `keyboard-quit`, by any outermost command that
  edited its buffer (any transaction in that buffer's log since the command started), by a
  Lisp batch that edits the buffer, and by leaving evil's insert state. `use_region_p` MUST
  be true when the active region is not empty, or a visual selection exists.
- **R11.** With it off, no region MUST be drawn or reported as the selection; the region
  commands still use the text between point and the mark.
- **R12.** Turning evil on with an active, non-empty region MUST make it a characterwise
  visual selection from the mark (point moved back one when it was after the mark); turning
  evil off with a visual selection MUST make it the active region (mark at the end the
  selection started from).

### Killing and yanking

- **R20.** `kill-region` MUST delete the region and add it to the kill ring (R28), then
  deactivate the mark.
- **R21.** `kill-ring-save` MUST add the region's text to the kill ring as copied text and
  deactivate the mark.
- **R22.** `kill-line` without a prefix argument MUST kill from point to the end of the
  line, or, at the end of a line, the line break; at the end of the buffer it MUST kill
  nothing and say `End of buffer`. With N > 0 it MUST kill from point to the start of the
  line N below (or the buffer's end), line breaks and all; with 0, from the line's start to
  point; with N < 0, from the start of the line -N up (or the buffer's start) to point, a
  kill before (R28).
- **R23.** `kill-word` MUST kill from point to N words on (R30); `backward-kill-word` to N
  words back; `evil-delete-backward-word` (insert state's `C-w`) one word back. A backward
  kill is a kill *before* (R28).
- **R24.** `zap-to-char` without an argument MUST read one character (`Zap to char: `) and
  run again with it. With N > 0 it MUST kill from point up to and including the Nth next
  occurrence; with N < 0, from the Nth occurrence before point to point (a kill before);
  N = 0 MUST act as 1. No such occurrence MUST fail with `bad-input`, `Search failed: C`.
  While a character is read, `C-g` gives up; another key that types no character MUST say
  `zap-to-char: not a character`.
- **R25.** `yank` MUST insert the newest kill at point, push an inactive mark at the
  insertion's start, leave point after it, and note the yank for `yank-pop`. An empty kill
  ring MUST say `Kill ring is empty`. Yanking an entry the pasteboard marked (a password
  manager's) MUST take it off the ring.
- **R26.** `yank-pop` right after `yank` or `yank-pop` (whose text is still where it was put)
  MUST replace that text with the usable entry N places older in the kill ring, newer for a
  negative N, going round; usable entries are those not empty and not marked by the
  pasteboard. Otherwise it MUST run `yank-from-kill-ring`.
- **R27.** `yank-from-kill-ring` MUST read an entry in the minibuffer (`Yank from kill ring:
  `), newest first, requiring a match, and insert it at point. Marked entries MUST NOT be
  offered. An empty ring MUST say `Kill ring is empty`.
- **R28.** A kill (R20, R22, R23, R24) MUST join the newest entry when the command before it
  killed (appended, or prepended for a kill before), and otherwise push a new entry as
  deleted text. An empty kill MUST add nothing but still count as a kill for the next
  command. In a read-only buffer a kill MUST NOT delete: it adds the text as copied and says
  `Buffer is read-only; text copied to the kill ring`.
- **R29.** The pasteboard: text another program put on the pasteboard MUST become the newest
  kill unless it already is; a marked item MUST be kept for one yank and dropped when
  anything else is killed; edom MUST never write a marked item back. `clipboard_write` MUST
  offer the newest kill unless it came from the pasteboard, or it is deleted text and
  yanks-only is on (`clipboard-yanks-only` `#t`, or `auto` while a page of the private
  profile is open), or it is remote control's. `set-clipboard-yanks-only` takes `yes`/`on`/`t`,
  `no`/`off`/`nil`, `auto` or a boolean; anything else fails with `bad-input` (`Give yes, no
  or auto, not "X"`). "Kept for one yank" covers every way evil reaches the item too: the
  `+` and `*` registers (`spec/input/evil.md` R140) and what `.` and the `.` register keep of
  an insert (`spec/input/evil.md` R139); their divergences are evil's.

### Motion

- **R30.** `forward-word` with N >= 0 MUST, N times, move over non-word characters then over
  word characters, stopping at the buffer's end; with N < 0, N times, move back over
  non-word then word characters, stopping at 0. `backward-word` is `forward-word` with -N.
- **R31.** `forward-sexp` MUST skip whitespace, then move past one expression: a bracketed
  group `(`, `[` or `{` to just after its matching bracket; a string from `"` to just after
  the next `"` not escaped by `\`; otherwise a run of symbol characters, or one character if
  none. At a closing bracket, at the buffer's end, or at an unmatched opening bracket or
  unterminated string, there is no expression.
- **R32.** `backward-sexp` MUST mirror R31 from before point. When N steps cannot all be
  taken, point MUST stay where the last step left it and the command fail with `bad-input`:
  `Scan error: no more expressions after point` (forward) or `... before point` (backward).
- **R33.** `forward-paragraph` with N >= 0 MUST, N times, skip separator lines then other
  lines (not past the last line); then point goes to the start of that line if it is a
  separator, else to its end. `backward-paragraph` MUST, N times, skip separator lines back
  then other lines back (not before line 0), and go to the start of that line. A negative N
  reverses the direction. A separator line has nothing but spaces, tabs and form feeds, as
  Emacs's default `paragraph-separate` says; evil's `{` and `}` (spec/evil.md) stop at empty
  lines only, as Vim's do.
- **R34.** `back-to-indentation` MUST move point to the first character of the line that is
  not a space or tab (or the line's end).

### Case, transposing, whitespace

- **R40.** The word case commands MUST change the case of the text from point to N words on
  (R30): `upcase` to upper case, `downcase` to lower case, `capitalize` each word's first
  word character upper and the rest of it lower. With N > 0 point MUST move to the end of
  that text; with N <= 0 it stays. A change that leaves the text equal MUST edit nothing.
- **R41.** The region case commands MUST change the case of the region as R40 does, keeping
  point. Case changes use full Unicode case mapping (`to_uppercase`, `to_lowercase`), so the
  text may change length.
- **R43.** `transpose-chars` without a prefix argument at the end of a line (or the buffer),
  with at least two characters before point, MUST swap the two characters before point;
  otherwise it MUST move the character before point N characters forward (back for N < 0,
  clamped to the buffer) and leave point after it. When point (after the end-of-line
  adjustment, which moves it back one) is 0 or the buffer's end, it MUST fail with
  `bad-input`, `Don't have two things to transpose`.
- **R44.** `transpose-words` MUST swap the word before (or around) point with the word after
  it, keeping the text between, and leave point after both; without two words it MUST fail
  as R43.
- **R45.** `just-one-space` MUST replace the spaces and tabs around point on its line with N
  spaces (none for N <= 0) and leave point after them. `delete-horizontal-space` MUST delete
  them, or with a prefix argument only those before point. Both MUST fail in a read-only
  buffer with `bad-input`, `Buffer is read-only`.
- **R46.** `open-line` MUST insert N newlines (none for N <= 0) after point, leaving point
  before them; read-only as R45.

### query-replace

- **R50.** `query-replace` and `query-replace-regexp` with no arguments MUST read the string
  (`Query replace: ` or `Query replace regexp: `, history `COMMAND-history`), then the
  replacement (`Query replace FROM with: `), then run again with both. An empty first answer
  MUST do nothing. From Lisp they take two strings; any other arguments MUST fail with
  `bad-input` (`NAME takes two strings: what to replace and what with`). An empty string to
  replace MUST fail with `bad-input`, `Nothing to replace`.
- **R51.** The search MUST ignore case exactly when the string to replace has no upper-case
  character. A literal string MUST match literally; a regexp is Emacs syntax translated to
  the engine's (`Invalid regexp: FROM` on failure). `^` and `$` MUST match at line
  boundaries.
- **R52.** The scope MUST be from point to the buffer's end, or, when the region is active
  and not empty, the region (which is then deactivated, and a visual state left). The end of
  a region scope MUST move with edits.
- **R53.** Each match MUST be shown with point after it, drawn with the face `match`, and the
  message `Query replacing FROM with TO: (y, n, !, ., ,, ^, q; ? for help)`; the next key is read
  by the session (spec/keymaps.md, the readers step).
- **R54.** The answer keys, looked up in `query-replace-map` alone: `y` and `SPC` replace this
  match and go to the next; `n` and `DEL` skip it; `!` replaces this and every later match
  without asking; `.` replaces this one and stops; `q`, `RET` and `ESC` stop; `?` says
  `y or SPC: replace; n or DEL: skip; !: replace the rest; .: replace and stop; ,: replace
  and stay; ^: back to the match before; q or RET: stop; any other key stops and is read as
  usual` and keeps asking.
- **R54a.** As Emacs's: `,` MUST replace the match and stay on it, the replacement drawn as
  the match; `y`, `SPC` and `n` then go on without replacing it again, and `.` stops. `^`
  MUST go back to the match asked about before (repeatedly, to the first), point after it;
  a match replaced already is shown as it now reads and an answer that replaces only goes
  on from it; one skipped is replaced by `y`. At the first match `^` says `No match before
  this one`. Every replacement of the session stays one undo step.
- **R55.** Any other key MUST stop the session and then be looked up as usual; `C-g` stops
  it (and runs `keyboard-quit`). Switching to another buffer or opening a prompt MUST stop
  it at the next key.
- **R56.** A replacement with `fold` (case ignored) and no upper-case letter of its own MUST
  follow the match: all upper case when the match has more than one letter and all are
  upper case; first letter upper case when the match's first letter is. In a regexp
  replacement `\&` MUST be the match, `\0` to `\9` the groups (empty when unmatched), `\\` a
  backslash; any other `\X` stays as written.
- **R57.** After an empty match the search MUST continue one character further. Every
  replacement of one session MUST be one undo step.
- **R58.** Stopping MUST remove the match's drawing, push an inactive mark where the scope
  started (point, or the region's start), as Emacs's `perform-replace` does, and say
  `Replaced N occurrence` (`occurrences` unless N is 1).
- **R59.** `replace-string` and `replace-regexp` MUST read as R50 (`Replace string: `,
  `Replace regexp: `), then replace every match in R52's scope without asking, as one undo
  step, push an inactive mark where the scope started and say R58's message.

### Filling

- **R60.** `fill-column` MUST be an integer of at least 1 (`bad-input`, `fill-column takes a
  positive integer`), 70 by default, a buffer's own value winning. `set-fill-column` MUST set
  the current buffer's to the prefix argument when positive, to point's column (at least 1)
  without one, and fail with kind `bad-input`, `Invalid fill column`, for N <= 0; it MUST
  say `Fill column set to C (was O)`.
- **R61.** A line's fill prefix MUST be: its indentation followed by a line comment start
  (the buffer's comment syntax when it has line comments; none when its comments are blocks;
  `//`, `#`, `;`, `--`, `%` when unknown), more of the start's last character or `!`, and the
  blanks after; else, in prose buffers (derived from `text-mode`), its indentation and a list
  marker (`-`, `*`, `+`, or 1 to 9 digits and `.` or `)`, followed by at least one blank and
  more text), the continuation being spaces to the item's text column; else its indentation.
- **R62.** A paragraph MUST be a run of non-blank lines of one kind (comment or not), split
  before each list item. `fill-paragraph` on a blank line MUST do nothing.
- **R63.** Filling MUST pack the paragraph's words with one blank between them, two after a
  word ending a sentence (`.`, `?` or `!`, perhaps before closing quotes or brackets) that
  had two blanks after it or ended a line, breaking before a word that would pass the fill
  column (a word longer than the column stands alone). The first line MUST keep its prefix;
  later lines take the second line's prefix when it is of the same kind and not an item,
  else the first line's continuation. Trailing blanks MUST be removed.
- **R64.** Point MUST stay on its text: after filling it is before the same non-whitespace
  character as before (counted from the paragraph's start).
- **R65.** A fill that changes nothing MUST edit nothing; one that changes MUST be one undo
  step.
- **R66.** `fill-paragraph` with a selection (an active region or a visual selection) MUST
  do as `fill-region`.
- **R67.** `fill-region` MUST fill every paragraph the selection touches, whole, leave visual
  state, and keep point on its text; without a selection it MUST say `The mark is not set
  now, so there is no region`.
- **R68.** With `auto-fill-mode` on, typing a space or a newline MUST, while the line typed
  on reaches past the fill column, break it at the last run of blanks after the prefix that
  starts within the column (else the first such run), replacing the run with a newline and
  the line's continuation prefix; the break MUST be part of the typed key's undo step. It
  MUST be on by default in prose buffers. A run of blanks at the end of what was typed is not
  a place to break.

### comment-dwim

- **R70.** With an active, non-empty region (or visual selection) `comment-dwim` MUST toggle
  the lines it covers, a last line the region ends at the start of excepted: if every
  non-blank line is commented, uncomment them; otherwise comment each non-blank line at the
  common indentation, as evil-commentary does (spec/evil.md).
- **R71.** Otherwise, when the current line has the comment start, it MUST move point past
  it, past repeats of its first character and one space.
- **R72.** Otherwise it MUST add a comment at the line's end: a space unless the line is
  blank or ends in whitespace, the start (doubled for Lisp-style syntaxes), a space, and the
  end with a space before it for block syntaxes; point goes after the start and its space.
  With no comment syntax known it MUST say `No comment syntax is known for this buffer
  (set-comment-syntax sets one)` and change nothing. A read-only buffer fails with
  `Buffer is read-only`.

### Later rules

- **R73.** The kill ring MUST keep at most `kill-ring-max` entries (Emacs's, 120 by
  default; a value below 1 counts as 1): a kill beyond them drops the oldest, and setting
  it lower drops the oldest beyond the new value at once.
- **R74.** `query-replace`, `query-replace-regexp`, `replace-string` and `replace-regexp`
  with a prefix argument that is not negative (`C-u M-%`) MUST replace only matches between
  word boundaries (Emacs's DELIMITED); their prompts then say `word` (`Query replace word:
  `, `Query replace word FROM with: `) and so does the question (`Query replacing word FROM
  with TO: ...`).
- **R75.** `kill-whole-line` MUST kill the line point is on with its line break (on the last
  line, the line break before it instead); with N > 0, from that line's start to the start
  of the line N below (on reaching the buffer's end, with the line break before); with 0,
  the line's text only; with N < 0, from the end of the line -N up to the end of point's
  line, a kill before (R28); from the buffer's start when there are not -N lines above.
- **R76.** In `query-replace-map`, `Y` MUST act as `!` and `N` as `q` (Emacs's keys for
  every buffer and the rest of this buffer of a multi-buffer replace; edom's replace one
  buffer).
- **R77.** `C-g` during a query-replace MUST stop it, keep the replacements made (one undo
  step), and say `Quit`, as Emacs's quit does, not R58's count.
- **R78.** `fill-paragraph` and `fill-region` with a prefix argument MUST also justify (as
  Emacs's `full`): every line of a paragraph but its last gets spaces added to the gaps
  between its words after its fill prefix, as evenly as they go with the leftmost gaps
  taking one more, until it reaches the fill column; a line with no gap, or that reaches
  the column already, is kept.

### Bounds and units

- **R79.** Every count these commands take MUST be the prefix argument as an `i64`
  (spec/commands.md R76) and MUST be clamped to what the buffer holds before use: a motion
  or kill by N words, lines, sexps or paragraphs MUST stop at the buffer's edge after at
  most as many steps as the buffer has of them, and `just-one-space`, `open-line` and
  `self-insert-command` MUST refuse a count whose text would pass 64 MiB (spec/commands.md
  R78, spec/core/text.md R66). No count,
  including `i64::MAX` and `-(2^63 - 1)`, MUST make one of them overflow, panic or allocate
  more than 64 MiB.
- **R80.** One kill ring entry MUST hold at most 64 MiB (bytes, UTF-8): a kill or a join
  that would make it longer MUST keep the text in the buffer deleted as asked and store
  only the first 64 MiB, saying `The kill was too large for the kill ring; it was cut`.
  The kill ring MUST hold at most 256 MiB in all; past that the oldest entries are dropped
  first. `kill-ring-max` MUST accept 1 to 10000; another integer MUST be refused with
  `bad-input` and leave the setting as it was.
- **R81.** Text from the pasteboard MUST be taken only up to 16 Mi UTF-16 code units; a
  larger item MUST NOT become a kill (A-20, 7d6d8d89, `webview/src/mac.rs`), and what edom
  writes to the pasteboard is at most R80's entry.
- **R82.** Columns (`set-fill-column` without an argument, filling, `auto-fill-mode`) MUST
  be counted in characters (Unicode scalar values), a tab advancing to the next multiple
  of 8; a wide character counts as one column. `fill-column` MUST accept 1 to 10000; a
  larger value MUST be refused with `bad-input` (`fill-column takes a positive integer`).

### Ordering and state

- **R83.** Whether the last command killed (R28) MUST be the state of the last command
  other than the prefix-argument commands (spec/commands.md R84): `C-k M-2 C-k`, `C-k C-u
  C-k` and `M-d M-- M-d` MUST each make one entry (549fa2c5). Any other command between two
  kills, including a motion, a command a Lisp command ran, a mouse click that moves point,
  and a command remote control ran, MUST end the join.
- **R84.** Kills of different principals MUST NOT join: a kill made for remote control or a
  guarded package right after an owner's kill (or the other way round) MUST push a new
  entry, so an entry is wholly one principal's (SEC-0104).
- **R85.** The mark state machine MUST be: *unset* (no mark) → *active* (`set-mark-command`,
  `mark-word`, `mark-whole-buffer`, `exchange-point-and-mark` without an argument, evil off
  with a selection) → *inactive* (R10's deactivations, `C-SPC C-SPC`, `keyboard-quit`)
  → *active* again (`exchange-point-and-mark`, `set-mark-command`); a mark once set MUST
  stay set (it follows edits, and a deletion around it leaves it at the deletion's start).
  Only killing the buffer unsets it.
- **R86.** A query-replace session MUST be in one of: *asking* (a match shown, the next key
  read), *replacing all* (after `!`), *ended*. Every path out of *asking* MUST end in
  *ended* with R58's (or R77's) cleanup: an answer that stops, any other key, `C-g`, a
  change of buffer, a prompt opening, the buffer being killed, and an edit to the buffer
  that the session did not make (a Lisp command's batch, a revert from disk, a process's
  output, an edit in another window). Such an outside edit MUST end the session before the
  next answer acts, and an answer MUST NOT replace text that is no longer the match it
  asked about.
- **R87.** While a query-replace asks, the key that answers MUST be the owner's: a key fed
  by remote control MUST end the session and be read as usual, as any other key does
  (R55), and a key typed ahead within 500 ms of the session starting MUST NOT answer its
  first question (spec/keymaps.md R31 applies to the question).
- **R88.** `yank-pop` MUST check that the text of the last yank is still where it was put
  (R26) by its content and position, so an edit in between (by anyone) makes it run
  `yank-from-kill-ring` instead of replacing other text.

### Principals and the pasteboard

- **R89.** A kill or copy made for any principal other than the owner (remote control, a
  guarded package, its hooks and timers) MUST NOT reach the system pasteboard, and MUST NOT
  make a join that does (R84); the owner's later `M-w` of the same text does.
- **R90.** Text deleted or copied from a concealed buffer (a secret prompt's input,
  spec/minibuffer.md) MUST NOT enter the kill ring and MUST NOT reach the pasteboard: a kill
  there deletes and stores nothing, `M-w` copies nothing, and `kill-ring-save` says
  `A secret is not copied`.
- **R91.** `yank`, `yank-pop` and `yank-from-kill-ring` MUST NOT run for a principal other
  than the owner (they are not edits-only, `core/src/principal.rs`), so no guarded package
  or remote client inserts what the owner copied (a password among it) where it can read
  it.
- **R92.** query-replace and replace-string run for a guarded package or remote control MUST
  NOT open a session the owner's next key answers: from them they MUST replace without
  asking (as `replace-string`), within the scope of R52.

### Hardening, second pass (2026-11-21)

- **R94.** A replace (`replace-string`, `replace-regexp`, `query-replace`'s `!`) MUST NOT
  grow the buffer without bound: before each replacement it MUST check that the buffer would
  stay within 64 MiB (bytes, UTF-8; spec/core/text.md R66's bound) and stop there with
  `bad-input` (`The replacements would make the buffer larger than 64 MiB; replaced N`),
  keeping what it replaced as one undo step. A regexp that matches the empty string at
  every position (`x*`, `^`) with a long replacement is the case this rules out; FROM and
  TO come from Lisp, a guarded package and remote control as well as the owner.
- **R95.** The regexp of `query-replace-regexp` and `replace-regexp` MUST be compiled with
  the same size and DFA limits as the control Lisp's regexps (`lisp_text`'s
  `REGEXP_SIZE_LIMIT`, `REGEXP_DFA_LIMIT`), and one past them MUST fail with `bad-input`
  (`Invalid regexp: FROM`), so a long regexp from a guarded package cannot take the editor
  thread's memory or time.
- **R96.** Where a secret being typed must not go is stated once, in
  spec/input/minibuffer.md#R89; this part's share is R90 (kills, copies, registers).

### Hardening, third pass (2026-11-22)

- **R97.** The system pasteboard MUST be read only when a command needs what it holds
  (`yank`, `yank-pop`, `yank-from-kill-ring`, evil's `p` and `P`, `kill-ring-save`'s
  check that its text is new), not before every key, and the read MUST NOT hold the
  editor's thread past 16 ms (editor's monotonic clock): an item whose data the pasteboard
  has only promised (Universal Clipboard's item from another device, an application that
  provides its data lazily) MUST be fetched off the input path or given up with `The
  clipboard did not answer`, so that a copy in another application never makes the next
  key in edom wait (invariant 5). Evil's `+` and `*` registers and `C-r +` are among the
  commands that need it, and the core reads them from what the front end last reported
  (spec/input/evil.md#R117), never from the pasteboard itself; evil's unnamed register is
  still the kill ring's newest entry (spec/input/evil.md#R110).

### Files on the pasteboard (2027-01-01)

- **R98.** `copy_files_to_clipboard(paths)` MUST put the files and directories named on the
  system pasteboard as files, an item with a file URL each, and leave the kill ring as it
  is; `+` and `*` then hold no text. It MUST copy nothing and fail when `paths` is empty
  (`bad-input`), when one does not exist, is not absolute or is on another machine
  (`file-error`), and for a principal other than the owner (spec/security/principals.md
  R33). `copy-file-to-clipboard` gives it the buffer's file, or the PDF or image the buffer
  shows, fails with `no-file` in a buffer with neither (a downloaded PDF among them, whose
  file goes with its buffer), and says when unsaved changes are not in what was copied. The
  front end takes the files from `clipboard_files_write`, once, and writes them after
  `clipboard_write`'s text.

## 5. State and persistence

In memory per buffer: the mark (a mark id of the buffer's text, which follows edits), the
active flag and the mark ring; globally the kill ring (at most `kill-ring-max` entries) with each entry's kind and time,
the last yank, whether the last command killed, a query-replace session, the hashes of the
last 16 marked pasteboard items (keyed hash, not the text). The fill state (`auto-fill-mode`
per buffer) and buffers' own `fill-column` are saved with the session; the kill ring and
marks are not written to disk.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `bad-input` | `The mark is not set now, so there is no region` | R9 |
| `bad-input` | `No mark set in this buffer` | R3, R5 |
| `bad-input` | `Search failed: C` | R24 |
| `bad-input` | `Scan error: no more expressions after point` / `before point` | R32 |
| `bad-input` | `Don't have two things to transpose` | R43, R44 |
| `bad-input` | `Buffer is read-only` | R45, R46, R72 |
| `bad-input` | `Nothing to replace`, `Invalid regexp: FROM`, `NAME takes two strings: ...` | R50, R51 |
| `bad-input` | `fill-column takes a positive integer`, `Invalid fill column` | R60 |
| `bad-input` | `Give yes, no or auto, not "X"`, `Give yes, no or auto` | R29 |
| message | `Kill ring is empty`, `End of buffer`, `Mark set`, `Mark deactivated`, `Replaced N occurrences` | as above |
| message | `The kill was too large for the kill ring; it was cut` | R80 |
| `bad-input` | (the setting's) | R80 (`kill-ring-max`), R82 (`fill-column`) |
| message | `A secret is not copied` | R90 |

After every `bad-input` above, the buffer, point, mark, mark ring and kill ring MUST be as
they were, except where the rule says a step was taken first (R32 leaves point at the last
step).

## 7. Security

The commands act as the owner or as the principal that runs them (spec/commands.md). The
pasteboard is untrusted input: its text becomes a kill, never code; items a password manager
marks are kept for one yank only, never offered by `yank-from-kill-ring` or `yank-pop`, and
never written back (SEC-0051). Kills made by remote control never reach the pasteboard
(SEC-0104). A regexp from the user is compiled by the `regex` crate, whose matching time is
linear in the text; searches look through windows of the rope rather than copying it
(decision 0155).

By attacker (docs/threat-model.md):

- **A guarded package** (its commands, hooks, timers) may run the kill commands, which are
  edits; its kills never reach the pasteboard (R89) and never join the owner's (R84); it
  cannot yank (R91), so it cannot read what the owner copied; it cannot open a
  query-replace the owner's keys answer (R92). Its counts are bounded (R79, R80).
- **The remote-control client**: as a guarded package (R89, R91, R92), and its keys end a
  query-replace rather than answer it (R87).
- **A web page** puts text on the pasteboard only through WebKit's paste hygiene
  (SEC-0050 to SEC-0057); what edom reads from it is bounded (R81) and a concealed item is
  kept for one yank (R29). **A terminal program** never reads the kill ring; pasting into
  it asks when the text has a line break or an escape (A-15).
- **A secret being typed** never becomes a kill (R90); where else it must not go is
  spec/input/minibuffer.md#R89.
- **A guarded package or remote client** running `replace-regexp` cannot exhaust memory or
  the editor thread through a replacement or a regexp (R94, R95).

## 8. Performance

Every command here runs on the editor thread. Searches in query-replace use rope windows,
not a copy of the buffer (`crate::lisp_text::find_forward`); no bench measures these
commands alone. `auto-fill` breaks at most 1000 times per key.

- **R93.** Each command of this part MUST return within 50 ms on the editor thread (editor's
  monotonic clock, release build) for a buffer of 10 MB with lines under the long-line
  limit, except `query-replace`'s `!` and `replace-string`, which MUST take time linear in
  the scope's length; `forward-sexp` and `fill-paragraph` MUST scan at most the paragraph
  or the expression they act on plus the blanks before it.

## 9. Conformance

| Rule | Test |
|---|---|
| R1, R2, R9, R10, R20, R21 | `core/tests/emacs_keys.rs::the_region_is_between_point_and_the_mark` |
| R3, R4, R25 (mark) | `core/tests/emacs_keys.rs::the_mark_ring_goes_back_through_earlier_marks` |
| R4 | `core/tests/emacs_keys.rs::the_mark_ring_keeps_sixteen_earlier_marks` |
| R5, R6, R7 | `core/tests/emacs_keys.rs::exchange_mark_whole_buffer_and_mark_word` |
| R11 | `core/tests/emacs_keys.rs::transient_mark_mode_off_leaves_the_region_undrawn` |
| R12 | `core/tests/emacs_keys.rs::evil_mode_turns_evil_on_and_off_at_run_time`, `core/tests/special_and_yank.rs::the_region_is_the_visual_selection` |
| R22, R28 | `core/tests/emacs_keys.rs::kill_line_kills_the_rest_the_line_break_or_n_lines` |
| R23, R28 | `core/tests/emacs_keys.rs::killing_words_in_a_row_makes_one_kill` |
| R28 | `core/tests/emacs_keys.rs::a_kill_in_a_read_only_buffer_copies` |
| R24 | `core/tests/emacs_keys.rs::zap_to_char_reads_a_character` |
| R26 | `core/tests/special_and_yank.rs::yank_pop_after_a_yank_replaces_it_with_older_kills_going_round` |
| R26, R27 | `core/tests/special_and_yank.rs::yank_pop_after_anything_else_reads_from_the_kill_ring`, the distribution's yank_from_kill_ring_offers_the_kills_newest_first_and_inserts_one, the distribution's a_password_managers_copy_is_not_offered |
| R29 | `core/tests/clipboard.rs::a_concealed_item_is_yanked_once_and_never_written_back`, `core/tests/clipboard.rs::killing_a_concealed_text_again_writes_it_concealed`, `core/tests/clipboard.rs::with_yanks_only_deleted_text_stays_in_edom`, `core/tests/clipboard.rs::yanks_only_is_on_by_itself_while_a_private_page_is_open` |
| R30 | `core/tests/emacs_keys.rs::word_motions_go_over_words_as_emacs_does`, `core/src/simple.rs::tests::words_are_letters_and_digits` |
| R31, R32, R33 | `core/tests/emacs_keys.rs::paragraphs_and_sexps`, `core/src/simple.rs::tests::sexps_are_groups_strings_and_symbols` |
| R33 | `core/tests/emacs_keys.rs::a_line_of_only_blanks_separates_paragraphs_in_emacs_not_in_evil` |
| R40, R41 | `core/tests/emacs_keys.rs::case_commands_change_words_and_the_region`, `core/src/simple.rs::tests::capitalizing_starts_each_word` |
| R43, R44 | `core/tests/emacs_keys.rs::transposing_swaps_characters_and_words` |
| R34, R45, R46 | `core/tests/emacs_keys.rs::whitespace_indentation_and_lines` |
| R50, R53, R54, R57, R58 | `core/tests/emacs_keys.rs::query_replace_asks_about_each_match` |
| R54, R55 | `core/tests/emacs_keys.rs::query_replace_stops_on_q_dot_and_any_other_key` |
| R54a | `core/tests/emacs_keys.rs::query_replace_comma_stays_and_caret_goes_back` |
| R52, R58, R59 | `core/tests/emacs_keys.rs::a_region_scoped_replace_leaves_the_mark_at_the_regions_start` |
| R51, R56, R59 | `core/tests/emacs_keys.rs::query_replace_regexp_and_case`, `core/src/replace.rs::tests::replacements_follow_the_case_of_the_match`, `core/src/replace.rs::tests::regexp_replacements_take_the_match_and_its_groups` |
| R60 | `core/tests/fill.rs::the_fill_column_is_seventy_until_set`, `::set_fill_column_refuses_a_column_below_one_with_bad_input` |
| R61 | `core/src/fill.rs::tests::prefixes_are_indentation_comments_and_list_items`, `core/tests/fill.rs::typst_code_is_never_a_fill_prefix` |
| R62, R63, R64 | `core/tests/fill.rs::fill_paragraph_fills_the_paragraph_at_point_and_keeps_point_on_its_text`, `core/tests/fill.rs::fill_paragraph_keeps_a_comment_start_and_joins_short_lines`, `core/src/fill.rs::tests::a_paragraph_is_packed_within_the_column`, `core/src/fill.rs::tests::sentences_end_with_two_blanks_where_they_had_them_or_ended_a_line`, `core/src/fill.rs::tests::list_items_continue_under_their_text` |
| R66, R67 | `core/tests/fill.rs::fill_paragraph_with_a_selection_fills_every_paragraph_it_touches` |
| R68 | `core/tests/fill.rs::typing_a_space_past_the_fill_column_breaks_the_line`, `core/tests/fill.rs::a_break_keeps_the_indentation_and_the_comment_start`, `core/tests/fill.rs::markdown_list_items_continue_under_their_text`, `core/tests/fill.rs::in_emacs_one_undo_takes_back_the_space_and_its_break`, `core/tests/fill.rs::off_nothing_breaks`, `core/tests/fill.rs::auto_fill_is_on_in_every_prose_buffer`, `core/src/fill.rs::tests::a_line_breaks_at_the_last_blank_within_the_column` |
| R70, R71, R72 | `core/tests/emacs_keys.rs::comment_dwim_comments_the_region_or_adds_a_comment` |
| R72 | `core/tests/emacs_keys.rs::comment_dwim_without_a_comment_syntax_says_so` |
| R73 | `core/tests/emacs_keys.rs::the_kill_ring_keeps_at_most_kill_ring_max_entries` |
| R74 | `core/tests/emacs_keys.rs::a_prefix_argument_replaces_whole_words_only` |
| R75 | `core/tests/emacs_keys.rs::kill_whole_line_kills_lines_with_their_breaks` |
| R76 | `core/tests/emacs_keys.rs::y_and_n_in_capitals_replace_the_rest_or_stop` |
| R55, R77 | `core/tests/emacs_keys.rs::c_g_stops_a_query_replace_and_says_quit` |
| R78 | `core/tests/fill.rs::fill_paragraph_with_a_prefix_argument_justifies`, `core/src/fill.rs::tests::justifying_spreads_spaces_between_the_words` |
| (s-c, s-x on the region) | `core/tests/emacs_keys.rs::command_c_and_x_act_on_the_region_without_evil` |

Rules no test checks yet:

- R8 (`M-<` and `M->` push a mark) is exercised only through other tests' setup.
- R52's region end moving with edits.
- R55's stop when the buffer changes or a prompt opens.
- R57's step over an empty match (its one undo step is checked by
  `query_replace_asks_about_each_match`).
- R72's read-only failure.

### Rules added in the hardening pass

| Rule | Test |
|---|---|
| R83 | `core/tests/emacs_keys.rs::kill_line_kills_the_rest_the_line_break_or_n_lines` (`M-- C-k` twice) |
| R80 | `core/tests/emacs_keys.rs::a_kill_ring_entry_keeps_at_most_64_mib_and_the_ring_256`, `core/tests/emacs_keys.rs::kill_ring_max_and_fill_column_take_1_to_10000` |
| R82 | `core/tests/emacs_keys.rs::kill_ring_max_and_fill_column_take_1_to_10000` (the bound; the counting of columns unchecked here) |
| R86 | `core/tests/emacs_keys.rs::an_edit_from_elsewhere_ends_a_query_replace_before_its_next_answer` (a Lisp batch; the other outside edits change the revision the same way) |
| R89 | `tests/integration/tests/remote_control.rs::what_a_client_kills_stays_off_the_pasteboard`, `core/tests/principals.rs::a_guarded_principals_kills_stay_off_the_pasteboard_and_join_no_one_elses` |
| R90 | `core/tests/principals.rs::a_secret_being_typed_never_becomes_a_kill` |

Untested (11): R79, R80, R81 (the core's side; the cap is the web view's), R82, R84, R85,
R86, R87, R88, R91, R92, R93.

### Rules added in the second hardening pass (2026-11-21)

Untested (3): R94, R95, R96 (a cross-reference; R90's test is listed above).

### Rules added in the third hardening pass (2026-11-22)

| Rule | Test |
|---|---|
| R97 | Untested. |
| R98 | `core/tests/this_file.rs::the_file_itself_is_copied_to_the_clipboard`, `core/tests/principals.rs::a_guarded_principal_copies_no_file_to_the_pasteboard`, `webview/src/mac.rs::files_are_written_as_file_urls`; the PDF and image case untested |

### Regressions

- Kills were not joined across prefix keys (549fa2c5): R83.
- A remote client's kills reached the pasteboard, also when it made the owner's kill
  longer (a13b804a, SEC-0104): R84, R89.
- Large pasteboard items were copied into the kill ring whole (7d6d8d89, A-20): R81.
- `set-fill-column` failed with an unlisted kind (e80c855d): R60.
- `transpose-words` found the wrong word before point (b224277f): R44.

### Tests to tag

These tests check a rule of this file but carry no `spec: input/emacs-editing#Rn` comment (test file: test (rules)):

- `core/src/fill.rs`: `prefixes_are_indentation_comments_and_list_items` (R61), `a_paragraph_is_packed_within_the_column` (R62, R63, R64), `sentences_end_with_two_blanks_where_they_had_them_or_ended_a_line` (R62, R63, R64), `list_items_continue_under_their_text` (R62, R63, R64), `a_line_breaks_at_the_last_blank_within_the_column` (R68).
- `core/src/replace.rs`: `replacements_follow_the_case_of_the_match` (R51, R56, R59), `regexp_replacements_take_the_match_and_its_groups` (R51, R56, R59).
- `core/src/simple.rs`: `words_are_letters_and_digits` (R30), `sexps_are_groups_strings_and_symbols` (R31, R32, R33), `capitalizing_starts_each_word` (R40, R41).
- `core/tests/clipboard.rs`: `a_concealed_item_is_yanked_once_and_never_written_back` (R29), `killing_a_concealed_text_again_writes_it_concealed` (R29), `with_yanks_only_deleted_text_stays_in_edom` (R29), `yanks_only_is_on_by_itself_while_a_private_page_is_open` (R29).
- `core/tests/emacs_keys.rs`: `the_region_is_between_point_and_the_mark` (R1, R2, R9, R10, R20, R21), `the_mark_ring_goes_back_through_earlier_marks` (R3, R4, R25 (mark)), `exchange_mark_whole_buffer_and_mark_word` (R5, R6, R7), `transient_mark_mode_off_leaves_the_region_undrawn` (R11), `evil_mode_turns_evil_on_and_off_at_run_time` (R12), `killing_words_in_a_row_makes_one_kill` (R23, R28), `zap_to_char_reads_a_character` (R24), `word_motions_go_over_words_as_emacs_does` (R30), `paragraphs_and_sexps` (R31, R32, R33), `case_commands_change_words_and_the_region` (R40, R41), `transposing_swaps_characters_and_words` (R43, R44), `whitespace_indentation_and_lines` (R34, R45, R46), `query_replace_asks_about_each_match` (R50, R53, R54, R57, R58), `query_replace_stops_on_q_dot_and_any_other_key` (R54, R55), `query_replace_regexp_and_case` (R51, R56, R59), `comment_dwim_comments_the_region_or_adds_a_comment` (R70, R71, R72), `command_c_and_x_act_on_the_region_without_evil` ((s-c, s-x on the region)).
- `core/tests/fill.rs`: `typst_code_is_never_a_fill_prefix` (R61), `fill_paragraph_fills_the_paragraph_at_point_and_keeps_point_on_its_text` (R62, R63, R64), `fill_paragraph_keeps_a_comment_start_and_joins_short_lines` (R62, R63, R64), `fill_paragraph_with_a_selection_fills_every_paragraph_it_touches` (R66, R67), `typing_a_space_past_the_fill_column_breaks_the_line` (R68), `a_break_keeps_the_indentation_and_the_comment_start` (R68), `markdown_list_items_continue_under_their_text` (R68), `in_emacs_one_undo_takes_back_the_space_and_its_break` (R68), `off_nothing_breaks` (R68), `auto_fill_is_on_in_every_prose_buffer` (R68).
- the distribution's tests/key_table.rs: the distribution's yank_from_kill_ring_offers_the_kills_newest_first_and_inserts_one (R26, R27), the distribution's a_password_managers_copy_is_not_offered (R26, R27).
- `core/tests/special_and_yank.rs`: `the_region_is_the_visual_selection` (R12), `yank_pop_after_a_yank_replaces_it_with_older_kills_going_round` (R26), `yank_pop_after_anything_else_reads_from_the_kill_ring` (R26, R27).

## 10. Divergences

- **Sexp motion** knows brackets, strings and symbols only, not the buffer's syntax table
  or tree-sitter; `'` and `;` are never part of a symbol, in any language.
- **query-replace's other answers and direction.** A negative prefix argument (Emacs:
  replace backward) is ignored, the session going forward over every match. Emacs's answer
  keys `C-r`, `C-w` (recursive edit) and `E` (edit the replacement) are not in
  `query-replace-map`; they stop the session and are read as usual (R55). (`,` and `^` are,
  R54a.)
- **A stale query-replace match (R86)** Resolved: the session keeps the buffer's revision when
  it asks, and an answer after an edit it did not make ends it, replacing nothing, with
  `Query replace ended: the buffer changed under it (replaced N)`.
- **Resolved (security round 2): kills in a secret prompt (R90), a guarded package's kills
  (R89), kills of different principals joining (R84).** `kill_text`, `kill-ring-save`,
  `push_copied`, `push_deleted` and evil's registers store nothing from a concealed buffer;
  every kill made while a principal other than the owner acts is kept off the pasteboard
  (`with_principal` brackets it as remote control's commands are), and a kill joins only
  one of its own principal's (`last_kill_by`).
- **query-replace is open to guarded packages (R92).** `query-replace` and
  `query-replace-regexp` are in `EDITS_ONLY` (`core/src/principal.rs`), so a guarded
  package opens a session that the owner's next key answers.
- **Kill ring entries, `kill-ring-max` and `fill-column` (R80, R82)** Resolved: an entry is cut
  to 64 MiB and the ring to 256 MiB (`core/src/clipboard.rs`); `kill-ring-max` takes 1 to
  10000 and `fill-column` 1 to 10000.

### Found in the second hardening pass (2026-11-21)

- **Reopened check of the resolved R90.** Confirmed in the code: `kill_text`
  (`core/src/simple.rs:154`), `push_copied` and `push_deleted`
  (`core/src/clipboard.rs:233`, `247`) and evil's `store` (`core/src/evil/commands.rs:165`,
  which `store_block` goes through) all store nothing from a concealed buffer; the test
  covers the Emacs kills and `M-w` but not evil's `y`, `d` or a block, which are by
  reading only.
- **A replace grows the buffer without bound (R94).** `replace_all`
  (`core/src/replace.rs:484` to `497`) replaces every match, one `Editor::edit` each
  (`replace_at`, `core/src/replace.rs:225`), with no check of the buffer's size or of the
  number of matches; `replace-regexp` is in `EDITS_ONLY`, so a guarded package's
  `(run-command "replace-regexp" "x*" LONG-TEXT)` over a 1 MB buffer asks for about a
  million copies of LONG-TEXT on the editor thread, each its own logged transaction.
- **query-replace's regexps use the regex crate's default limits (R95).** `compile`
  (`core/src/replace.rs:107`) calls `Regex::new`, whose size limit (10 MiB) is five times
  the control Lisp's (`core/src/lisp_text.rs:46`, 2 MiB); bounded, but not the bound the
  rest of edom keeps.

### Found in the third hardening pass (2026-11-22)

- **Every key reads the pasteboard on the input path (R97).** `on_chord` calls
  `pull_clipboard` before each chord (`shell/src/app.rs:727-728`, `:944-953`), and
  `Clipboard::changed` (`webview/src/mac.rs:2855-2879`), on the main thread, calls
  `stringForType` whenever the change count moved; for a promised item that call waits
  until the providing application or device hands the data over. Found by reading; no
  time measured.
- **Rechecked:** R92 (query-replace in `EDITS_ONLY`, `core/src/principal.rs:71-72`), R94
  (no size check in `core/src/replace.rs`) and R95 (`Regex::new`, `core/src/replace.rs:127`)
  are still open.

### Ninth pass (2026-11-24)

- **R89, R90, R91: the tests do not cross the boundary.** R89's remote-control half crosses
  the socket (`tests/integration/tests/remote_control.rs::what_a_client_kills_stays_off_the_pasteboard`);
  its guarded-package half
  (`core/tests/principals.rs::a_guarded_principals_kills_stay_off_the_pasteboard_and_join_no_one_elses`)
  and R90 (`a_secret_being_typed_never_becomes_a_kill`) name the principal inside the core
  (`run_command_for_invoke_by`, `with_principal`), not through the Lisp host; R91 has no
  test at all, so that `yank`, `yank-pop` and `yank-from-kill-ring` are refused to a
  guarded package's `run-command` and to remote control's `command` method is checked
  only by their absence from `EDITS_ONLY` (`core/src/principal.rs`). The kills
  `kill_how` keeps off the pasteboard are those made while `acting_principal` is set
  (`core/src/clipboard.rs:236-243`): a request the host answers for nobody is the owner's
  kill and reaches the pasteboard (spec/security/principals.md D23's class). Found by
  reading.

