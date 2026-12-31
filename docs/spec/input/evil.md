# Evil

## 1. Scope

This part is edom's evil: Vim-style modal editing built on the keymap layers. It owns the
states (normal, insert, visual characterwise, linewise and block) and where they live (per
buffer), operators and how they combine with counts, motions and text objects, Vim's
registers (the unnamed one being the kill ring as evil sees it), marks and the jump list, the visual-state
commands, the ex command line and each supported `:` command, `.` repeat, the add-ons the
owner's configuration uses (surround, commentary, lion, indent-plus, evil-tex's objects as
far as they share this machinery), and `evil-mode`.

It does not cover: which layers precede which and how a key is looked up (spec/keymaps.md,
whose R36 says which evil layer is on in which state), the leader map's keys
(spec/keymaps.md R37 to R43), Emacs's own editing commands that evil shares state with
(spec/emacs-editing.md: the kill ring, the region, filling, comment syntax), the minibuffer
the ex line is read in (spec/minibuffer.md), window commands under `C-w` (the windows
part), search (`/`, `?`, `n`, `N`: the search part), and the full key tables, which are
`docs/reference/keys.md` ("Normal state", "Visual state", "Insert state").

## 2. Terms

- **Position**, **line**: as spec/emacs-editing.md: positions in characters; lines are the
  rope's, counted from 0 inside the core, so a text ending in a newline has a last empty
  line. Ex addresses count lines from 1.
- **State**: `Normal`, `Insert`, `Visual { linewise }`, `VisualBlock`. "Visual state" means
  any of the three visual ones.
- **Operator**: a command that waits for a motion or text object and then acts on what it
  covers: `evil-delete` (`d`), `evil-change` (`c`), `evil-yank` (`y`), `evil-indent` (`=`),
  `evil-fill-and-move` (`gq`), `evil-fill` (`gw`), `evil-commentary` (`gc`),
  `evil-commentary-yank` (`gy`), `evil-lion-left` (`gl`), `evil-lion-right` (`gL`), the
  surround operators `ys` and `yS` (`y` then `s`/`S`), the case operators `evil-downcase`
  (`gu`), `evil-upcase` (`gU`), `evil-invert-case` (`g~`), and the shift operators
  `evil-shift-right` (`>`) and `evil-shift-left` (`<`).
- **Pending operator**: an operator typed and waiting; not a state (`evil_state()` stays
  `Normal`); the input state is `operator` (spec/keymaps.md).
- **Motion kind**: exclusive (the range ends before the later position), inclusive (it
  includes the character at the later position), linewise (whole lines).
- **Span**: what an operator acts on: characters `[start, end)` or lines `first..=last`.
- **Word class**: blank (whitespace), word (alphanumeric or `_`), punctuation (anything
  else); for the `W` motions and objects everything not blank is one class.
- **Register**: one of Vim's registers (R110), named by a character. The **unnamed
  register** `"` is the newest entry of the kill ring, with a flag that it was stored
  linewise (kept while the kill ring keeps the length it had then) or as a block. Each
  register holds a text and its **kind**: characters, lines or a block of a width.
- **Big delete**: a delete or change whose text is lines, holds a line break, or was made
  with `%`, `{` or `}` (Vim's list, of the motions edom has, R113).
- **Unit**: the keys typed since the editor was last idle in normal state.
- **Count**: the prefix argument as evil types it (`1` to `9`, then digits).

## 3. Interface

### Commands and keys

The commands, their effect classes and keys are `docs/reference/keys.md`'s normal,
visual and insert tables; each has a docstring, and `describe-key` explains every key. The
rules below name commands by those names. The ex commands are in R60.

### Settings and modes

| Name | Type | Default | Notes |
|---|---|---|---|
| `evil-mode` | boolean (global minor mode) | `#f` in the core; the app turns it on unless `--emacs` | R1 |
| `evil-leader-key`, `evil-leader-alt-key`, `evil-localleader-key`, `evil-localleader-alt-key` | strings | `SPC`, `C-c SPC`, `SPC m`, `C-c SPC m` | spec/keymaps.md |
| `comment-syntax` | string, buffer-local | unset | R54 |
| `:set shiftwidth` (`sw`) | integer, editor-wide | 4 | not a registry setting (R71) |

### Lisp

Control Lisp: `(evil-set-register REGISTER TEXT)`, REGISTER a character (`#\a`) or a
string of one, which runs the command `evil-set-register` (R127).

### Rust (`edom_core::Editor`)

`set_evil(on)`, `evil_mode(on)`, `install_evil()`, `evil_enabled()`, `evil_state()`,
`evil_state_of(buffer)`, `evil_set_state(state)`, `evil_pending_operator()`,
`keys_in_progress()`, `selection()`, `selection_in(buffer, head)`, `evil_ex_execute(line)`,
`evil_mark_in(buffer, name)`, `comment_syntax(buffer)`, `set_comment_syntax`,
`evil_get_register(name)`, `evil_register(name)`, `evil_registers()`,
`evil_named_register(name)`, `evil_set_register(name, text)`; in
`edom_core::evil::registers`: `RegisterText`, `RegisterKind`, `keys_to_text`,
`text_to_keys`, `is_register`, `is_writable`, `REGISTER_ERROR` (`register-error`); in
`edom_core::evil::expression`: `CONTROL_EVAL_REGISTER`, `EXPRESSION_EVAL`,
`EXPRESSION_VALUE`, `VALUE_MAX`, `VALUE_WAIT_MAX` (R144 to R149). Types:
`EvilState`, `Selection`, `Block`, `motion::Motion`, `motion::MotionKind`,
`textobj::TextObject` (all public in `edom_core::evil`).

## 4. Behaviour

Rules are numbered in groups of ten by topic; a number skipped between groups was never
used.

### Evil on and off

- **R1.** `Editor::new()` MUST install evil's commands and layers with evil off: no evil
  layer enabled, typing inserts. `set_evil(true)` and `evil-mode` on MUST put every buffer
  in normal state, clear every pending operator, character read, unit and held undo group,
  and enable the layers of normal state; off MUST disable every evil layer.
- **R2.** `evil-mode` MUST be a global minor mode: no argument toggles, a positive one turns
  it on, zero or negative off. Turning it off with a visual selection MUST make the
  selection the active region; turning it on with an active non-empty region MUST make it a
  characterwise visual selection (spec/emacs-editing.md R12).

### States

- **R3.** Each buffer MUST have its own state and visual anchor; a buffer not yet current is
  in normal state. Changing the current buffer MUST keep the old buffer's state and anchor
  (unless normal, or the buffer was removed) and restore the new one's, and MUST cancel a
  pending operator, character read and count. Two windows on one buffer share its state;
  the selection's head is the selected window's point.
- **R4.** `ESC` (`evil-normal-state`) MUST return to normal state and cancel a pending
  operator, count and key sequence; `ESC` typed after an unfinished key sequence first
  abandons it. Leaving insert state MUST NOT move point except as R5 says, and MUST
  deactivate the Emacs region.
- **R5.** Outside insert state point MUST NOT rest after the last character of a non-empty
  line: after every command and before every key it is moved back onto that character.
- **R6.** Outside insert state an unbound printable key MUST be undefined (it does not
  insert); in insert state the `global` layer and buffer layers apply as without evil, and
  `evil-insert` binds only `ESC`, `C-w` (`evil-delete-backward-word`) and `s-/`.
- **R7.** A visit to insert state MUST be one undo step together with the command that
  entered it (`c w`'s delete, `o`'s new line): every native command recorded while in
  insert state joins the held group. Leaving insert state, or leaving the buffer, MUST end
  the step; a Lisp command run meanwhile keeps its own step, splitting the visit.
- **R8.** The minibuffer MUST have its own state: opening a prompt puts it in insert state,
  leaving the buffer below in its state; closing restores that state.

### Counts, operators, motions

- **R10.** `1` to `9` MUST start a count (`digit-argument` in `evil-motion`); `0` is
  `evil-beginning-of-line` unless a count is being typed. A count typed before an operator
  and one before its motion MUST multiply (`2d3w` covers six words), except for the align
  operators, whose count says which occurrence to align on.
- **R11.** An operator key MUST record the pending operator and switch `evil-normal` off and
  `evil-operator-pending` on (spec/keymaps.md R36). The operator stays pending only across
  the keys of a count and the commands that say so; any other command ends it.
- **R12.** A motion with no operator pending MUST move point; with one, it MUST hand the
  operator the span from point to the motion's target: linewise motions give lines,
  inclusive ones the characters including the target, exclusive ones the characters before
  it. A motion that cannot be made (no such character, already on the last line) MUST do
  nothing.
- **R13.** The operator key typed again while it is pending (`dd`, `cc`, `yy`, `==`, `gqq`,
  `gww`, `gcc`, `gyy`) MUST act on the current line (and `count - 1` lines below it).
- **R14.** `w` under `c` or `ys` MUST cover a word without the blanks after it (as `ce`).
- **R15.** The motions MUST be, as `core/src/evil/motion.rs` defines them: `h`/`l` within
  the line (`l` at most to the line's end); `j`/`k` keeping a goal column, linewise, `None`
  on the last/first line; `RET` down to the first non-blank, linewise; `w`/`W` to the start
  of the next word (an empty line is a word), `b`/`B` to the previous word's start, `e`/`E`
  to the next word's last character (inclusive); `0` the line's start, `^` its first
  non-blank, `$` the end of the line `count - 1` lines down; `gg`/`G` the first non-blank of
  line `count` (default first/last), linewise; `{`/`}` to the previous/next empty line (or
  the buffer's start/end); `f`/`t` forward to (inclusive) or before (exclusive) the
  `count`th character on the line, `F`/`T` backward, `;`/`,` repeat the last find, a
  repeated `t` skipping an adjacent match; `%` to the matching bracket (inclusive); `gj`,
  `gk`, `g0`, `g$` by screen rows when the window wraps, else as `j`, `k`, `0`, `$`.
- **R16.** `G`, `gg`, `%`, `{`, `}`, searches, mark jumps, `:LINE` and jumps to a definition
  (those `M-,` goes back from) MUST add the place they leave to the jump list (at most 100 places); `C-o` and `C-i` walk it back and forward,
  with a count that many places.
- **R17.** `f`, `F`, `t`, `T`, `r`, `m`, `'`, `` ` `` and the add-ons' readers MUST make the
  next printable key a character argument, run as `evil-char-argument`; a key that types no
  character cancels the read and is then looked up as usual (`RET` and `DEL` are taken by
  readers of text read key by key; `RET` by the align operators).

### Text objects

- **R20.** `iw`/`iW`: the run of one word class at point (on its line), each further count
  adding the next run. `aw`/`aW`: a word with the blanks after it, or before it when none
  follow; on blanks, the blanks and the next word.
- **R21.** `i"`, `i'`, `` i` `` and their `a` forms: the quoted string on point's line
  containing point, or else the next one; quotes pair from the line's start; a backslash
  escapes the next character; `a` includes the quotes.
- **R22.** `i(` `i)` `ib`, `i[` `i]`, `i{` `i}` `iB`, `i<` `i>` and their `a` forms: the
  `count`th pair enclosing point; `a` includes the brackets. Brackets in strings and
  comments count like any other.
- **R23.** `ip`/`ap`: a run of non-empty lines (or a run of empty lines); `ap` adds the
  empty lines after it, or before it when none follow; linewise.
- **R24.** `it`/`at`: the innermost element whose tags or content contain point, tags matched
  by name, looked for within a bounded window around point; `it` is the content.
- **R25.** `ii`, `iI`, `iJ` and the `a` forms (evil-indent-plus): the lines around point
  indented at least as its line, blank lines included; `I` adds the first less-indented
  line above, `J` that and the one below; `a` adds the blank lines after, or else before;
  linewise. A tab counts to the next multiple of 8.

### The register and paste

R30 to R32 say what the operators store and put without a register named; R110 to R128
say which registers there are and what naming one changes.

- **R30.** `d`, `c`, `x`, `X`, `s`, `D`, `C`, `S` and their visual forms MUST store what they
  delete as a new kill ring entry (deleted text); `y`, `Y` and visual `y` as copied text.
  What lines operators store MUST be marked linewise; a block, as a block.
- **R31.** `p` MUST insert the register after point, or below the current line when it is
  linewise; `P` before point or above the line. A count repeats it, at most 10 000 times and
  64 MiB. A later Emacs kill (`C-k`) makes the register characterwise again.
- **R32.** Visual `p` and `P` MUST replace the selection with the register, and the register
  then holds what was selected. A block register is put as a block.
- **R33.** Withdrawn (EV-0034): the registers are R110 to R128.

### Registers (EV-0034)

- **R110.** The registers MUST be Vim's: the unnamed register `"` (the kill ring's newest
  entry, Terms); `0` (the last yank); `1` to `9` (big deletes, newest in `1`); `-` (the
  last small delete); `a` to `z` (named; `A` to `Z` name them for appending, R114); the
  read-only `.`, `:`, `%`, `#`, `/` (R116); `_` (the black hole, R115); `+` and `*` (the
  pasteboard, one register by two names, as Vim's on macOS, R117); `=` (the expression
  register, R144 to R150). Each register MUST keep its kind; registers MUST start empty.
- **R111.** `"` followed by a register's name (`evil-use-register`, in normal and visual
  state) MUST make that register the one the next command reads or writes: `y`, `d`, `c`,
  `x`, `X`, `s`, `S`, `D`, `C`, `Y`, `p`, `P`, the visual operators and visual `p`, the
  add-ons' yanks (`gy`). A count MAY come before `"`, after the name, or both, as R10
  says (`3"ayy`, `"a3yy`). The name MUST be forgotten once a command ran that did not use
  it and leaves no operator, count or character read pending (`"aj` then `yy` copies to
  the unnamed register), and on `ESC`, `C-g` or a key bound to nothing. A character that
  names no register MUST fail with `register-error` `Invalid register name: C`; `=`
  as R144 and R145 say.
- **R112.** A yank MUST store its text in the register named, else in the unnamed register
  and `0`. Naming a register other than `_` MUST also make the unnamed register hold what
  that register now holds (Vim's "the unnamed register points to the last used one");
  `0` changes only for a yank with no register named.
- **R113.** A delete or change with no register named MUST store its text in the unnamed
  register and: when it is big (Terms), in `1`, the older `1` to `8` moving to `2` to `9`
  and `9`'s text dropped, and, for a big delete within one line (`d%`), in `-` as well;
  otherwise in `-` alone. With a letter named, the text goes to that register and the
  unnamed one, and a big delete still shifts into `1`, as Vim's does.
- **R114.** An upper-case letter MUST append to its lower-case register: characters to
  characters run on; when either is lines (or a block), the result is lines, each part on
  lines of its own (a line break added after a part that has none). The unnamed register
  then holds the whole register.
- **R115.** `"_` MUST store nothing anywhere: the unnamed register, `0` to `9` and `-`
  stay as they were; the text is still deleted. Read, `_` is empty.
- **R116.** `.` MUST hold the text typed in the last visit to insert state (in a buffer
  that is not a prompt and not concealed): characters typed, `RET` as a line break, `DEL`
  taking back the last one, and what `C-r` inserted; `:` the last ex line the owner typed
  at `:`; `%` the file name of the current buffer (of the buffer below a prompt); `#` the
  file name, else the name, of the buffer used before it in the workspace
  (`last_buffer`); `/` the pattern of the last search. Naming one of them, or `=`, for a
  command that writes MUST fail with `register-error` `Register C is read-only` before the
  buffer changes.
- **R117.** `+` and `*` MUST read what the pasteboard held when the front end last told
  the editor (`clipboard_arrived`) or the editor last wrote there, without reading the
  pasteboard on the editor's thread (spec/input/emacs-editing.md#R97): lines when it is
  the kill ring's newest entry stored as lines or it ends with a line break. Writing them
  MUST make the text the kill ring's newest entry as copied text, so that it reaches the
  pasteboard even while `clipboard-yanks-only` keeps deletes off it. An item the
  pasteboard marks (a password manager's) MUST be put once and then be gone, as a yank
  takes it, and MUST NOT be played as keys (`@+` fails with `register-error`). Only the
  owner's commands read or write them: for another principal, reading MUST fail with
  `effect-denied`.
- **R118.** `p`, `P` and visual `p` with a register named MUST put that register's text as
  its kind says (R31, R32); without one, the unnamed register. Visual `p` MUST then leave
  the replaced text in the unnamed register (evil's `evil-kill-on-visual-paste`), the
  register put staying as it was. A register that holds nothing MUST put nothing and say
  `Nothing in register C` (`Nothing to paste` for the unnamed one).
- **R119.** `:registers` and `:display` MUST list, in the order `"`, `0` to `9`, `a` to
  `z`, `-`, `.`, `:`, `%`, `#`, `/`, `+`, each register that holds something, or only
  those named in the argument (`:reg a0`), as `Type Name Content` and then one line each:
  two spaces, the kind's letter (`c`, `l`, `b`), two spaces, `"` and the name, three
  spaces, and the first 60 characters of the text, a line break shown `^J` and another
  control character `^X`. With nothing to list it MUST fail with `ex-error`. A marked
  pasteboard item is not listed, nor `+` for a principal other than the owner.
- **R120.** `C-r` (`evil-paste-from-register`, layer `evil-insert`) followed by a
  register's name MUST insert the register's text at point, in insert state and in a
  prompt (which is in insert state with evil on); `C-r C-w` MUST insert the word (letters,
  digits, `_`) at or after point of the buffer below the prompt (of the current buffer in
  insert state). In a prompt a text of lines goes in without its last line break. A name
  that is no register MUST fail with `register-error`; an empty register inserts nothing
  and says `Nothing in register C`.
- **R121.** `q` MUST store the macro it records in its register as text, the keys written
  in Vim's key notation (`keys_to_text`): a character as itself (a space too), `<` as
  `<lt>`, a control character as `<Char-N>`, other keys as `<CR>`, `<Tab>`, `<Esc>`, `<BS>`,
  `<Del>`, `<Space>` (with a modifier), `<Left>` ..., `<PageUp>`, `<PageDown>`, `<F1>` to
  `<F12>`, and modifiers as `C-`, `M-`, `D-` (Command, edom's `s-`), `S-` inside the angle
  brackets (`<C-a>`, `<S-Tab>`, `<C->>`). The register's kind MUST be characters and the
  unnamed register MUST NOT change (`q"` excepted, which records into it). `@` followed by
  any register's name MUST play the register's text as keys (`text_to_keys`): `<...>`
  read in that notation, names in any case, `<A-x>` as `<M-x>`, `<Enter>`, `<Return>`,
  `<NL>` as `<CR>`, `<Bar>`, `<Bslash>`, `<Char-0x41>` and `<Char-0101>`; `<` that starts no
  such key (`<b>` among them: a single character needs a modifier) typed as itself; a
  line break as `RET`, a tab as `TAB`, the escape character as `ESC`, DEL as `DEL`, other
  control characters as `C-` their letter. `text_to_keys(keys_to_text(K))` MUST be `K` for
  every key sequence `K`. So `"ap` puts a macro, an edit and `"ay$` (or `"ayy`, whose line
  break is then `RET`) change it, and `@a` plays the changed one; `@0`, `@"`, `@+` play
  those registers.
- **R122.** `@:` MUST run the last ex line of `:` (R116) again, a count times, as an ex
  line (not as keys); with none it MUST fail with `register-error` `No previous command
  line`. `@@` after `@:` MUST run it again.
- **R123.** `:put x`, `:delete x [N]` and `:yank x [N]` MUST use register x as `p` (a
  register of characters put as a line), `d` and `y` with `"x` do; a digit there is the
  count, not a register. `:put` of an empty register MUST fail with `ex-error` `Nothing in
  register C`.
- **R124.** Only the owner's commands MUST write a register other than the unnamed one:
  `"` and `C-r` are not edit-only commands (spec/security/principals.md), so another
  principal cannot run them, and a delete or yank made for another principal MUST go to
  the kill ring alone (kept off the pasteboard, R99), never to `0` to `9`, `-` or a
  letter. `@"` MUST fail with `register-error` when the kill ring's newest entry is
  another principal's kill or a marked pasteboard item, so nothing a client wrote is
  played as the owner's keys.
- **R125.** A register MUST hold at most 64 MiB (bytes, UTF-8; `KILL_MAX_BYTES`, as a kill
  ring entry): longer text is cut at a character's edge, appends included. Text played
  with `@` MUST be read as at most `MACRO_KEYS_MAX` (100000) keys: one more MUST fail with
  `kmacro-error` `A keyboard macro has at most 100000 keys` before the rest is read.
- **R126.** Registers MUST NOT be written to disk: after a restart they are empty, as Vim's
  without a viminfo file (the unnamed register is the kill ring, which is not saved either).
- **R127.** `evil-set-register` (from Lisp `(evil-set-register #\a "text")`) MUST set the
  register as a yank into it would, lines when the text ends with a line break, an
  upper-case letter appending; a read-only register MUST fail as R116 says.
- **R128.** Text in a concealed buffer (a secret prompt's input) MUST NOT enter any
  register (spec/input/emacs-editing.md#R90): a delete or yank there stores nothing, the
  register named included, and what is typed there is not `.`. A macro recorded across a
  secret prompt has already stopped before its keys (spec/input/kmacro.md#R50), so no
  register holds them.

### Visual state

- **R40.** `v`, `V` and `C-v` MUST enter characterwise, linewise and block visual state, or
  leave it when typed in that same kind, switching kinds otherwise. A characterwise
  selection MUST include the characters under both ends; a linewise one whole lines; a block
  a rectangle of character columns (a tab is one column) over the lines, lines ending before
  its left edge having no part; after `$` the block runs to every line's end.
- **R41.** `o` MUST move point to the selection's other end; `O` in a block to the other
  corner on the same line, otherwise as `o`.
- **R42.** In visual state an operator key MUST act on the selection at once and leave
  visual state; a motion extends the selection; a text object extends it to cover the object.
- **R43.** `~`, `u`, `U` MUST switch, lower and upper the case of the selection; `r` MUST
  replace every selected character with the character read; `>`/`<` MUST shift the
  selected lines by the shift width (a count times; `<` only as far as they have blanks),
  in a block at its left edge.
- **R44.** `I` on a block MUST insert at the block's left edge on every line that reaches
  it (a line whose end is at or past the edge, as evil's `evil-insert-skip-empty-lines`
  compares; EV-0039), what is typed going to each line when insert state is left (R157);
  `A` after the block on every line, short lines filled with spaces, or at each line's end
  after `$`; on lines, `I` at each line's first non-blank and `A` at each end, the last
  line included when it is empty (R160).
- **R45.** Leaving visual state MUST set the marks `<` and `>` to the selection's ends.
- **R157.** A block insert (`I`, `A` and `c` on a block; `I` and `A` on lines) MUST record
  the keys typed in its insert state as `.` records them (a command declared a change
  repeat as the edit it made around point, an ignored one not at all) and, when insert
  state is left, type them again on each other line with point at that line's place, as
  evil's `evil-cleanup-insert-state` replays `evil-insert-repeat-info` over
  `evil-insert-vcount` (EV-0039). So `DEL`, `C-w` and the like typed before the column
  delete before it on every line, a line break typed is typed on every line, and the text
  reaches every line whatever typed it: a key, the system's committed text (typed as keys,
  spec/input/keymaps.md#R107), a keyboard macro or `.`. The key that leaves insert state
  is not typed again. A key that leaves insert state or the buffer while the copies are
  typed ends that line's copy.
- **R158.** When a key of the insert ran a Lisp command, or the insert recorded more than
  4096 steps, the copies MUST instead be what the insert did to the first line, relative
  to where it began (the Lisp command cannot be typed again while the core waits for
  nothing).
- **R159.** The copies MUST join the insert's undo step, MUST NOT be recorded for `.` or
  into a keyboard macro, and MUST be typed once the command that left insert state has
  finished (or at once outside any command). A count (`3I`) MUST type the text that many
  times on every line, the first included. Point is left where insert state was left on
  the first line.
- **R160.** `I` and `A` on lines MUST reach every selected line, the last included when it
  is empty (a linewise selection ends at the last line's end, which is its start then).

### Marks

- **R46.** `m{a-z}` MUST set a mark of the buffer, `m{A-Z}` a global one naming its buffer.
  `'{mark}` goes to the mark's line's first non-blank (linewise), `` `{mark} `` to the mark
  itself (exclusive); both are motions for operators. An unset mark MUST fail with kind
  `mark-not-set`.
- **R47.** Marks MUST follow edits (text inserted before moves them; a deletion around one
  leaves it at the deletion's start). Special marks: `'` (where the latest jump started),
  `.` (the last change), `^` (where insert state was last left), `[` and `]` (the bounds of
  the last change or yank), `<` and `>` (the last visual selection).
- **R48.** A global mark whose buffer goes MUST keep the file's path, line and column and
  open the file when jumped to. Global marks are saved in the session, and a buffer's own
  marks with the buffer.

### Add-ons

- **R50.** Surround: `ys{motion}{char}` MUST put the pair `char` names around what the motion
  covers (`yss` the line): `(`, `[`, `{` with a space inside; `)`, `]`, `}`, `b`, `B` without;
  `>` angle brackets; `#` `#{ }`; `t` or `<` a tag read up to `>` or `RET`; `f` a function
  call whose name is read; any other character itself on both sides. `yS` and linewise
  motions put the pair on lines of their own. Visual `S`/`gS` surround the selection.
  `ds{char}` MUST delete the pair around point, `cs{old}{new}` replace it (`t` a tag, `w` a
  word).
- **R51.** Commentary: `gc{motion}` and `gcc` MUST comment the lines (at their common
  indentation, blank lines left alone) unless every non-blank line is commented, then
  uncomment; `gy` copies the lines first; block syntaxes wrap each line.
- **R52.** Lion: `gl{motion}{char}` MUST align the lines on the character by putting blanks
  before it, `gL` after it; `/` reads a text to align on (empty: the last one); a count says
  which occurrence.
- **R53.** Every add-on edit MUST be one undo step; `.` MUST repeat it with its character
  and tag; a visual form (`S`, `gS`, visual `gc`, `gl`) over as much from point (R131).
- **R54.** A buffer's comment syntax MUST be its `comment-syntax` setting, else what its
  file name says, else its language's (Typst `//`, Markdown `<!-- -->`); none known MUST
  leave the lines alone and say `No comment syntax is known for this buffer
  (set-comment-syntax sets one)`.

### The ex command line

- **R60.** `:` (`evil-ex`) MUST read a line in the minibuffer (prompt `:`, history `ex`,
  completion of command names, of file names after the commands that take one and of buffer
  names after `:b` and `:bd`, keys of the layer `evil-ex`: `<up>`/`<down>` history, `DEL`
  on an empty line leaves) and run it. From visual state the line MUST start as `'<,'>`
  (and normal state is entered); with a count N, as `.` for 1 and `.,.+N-1` otherwise. Given
  a string argument it runs that line without reading.
- **R61.** A line MUST be read as: leading `:`, spaces and tabs skipped; an optional range;
  a name; an optional `!`; the argument. The range is `%` (every line) or addresses joined
  by `,` (both relative to the current line) or `;` (the next relative to the previous
  address): an address is a number, `.`, `$`, `'x` (a mark's line), `/pat/` (the next line
  matching, wrapping), `?pat?` (the previous), each followed by any number of `+N`/`-N` (N
  default 1); an address of offsets alone is relative to the current line. An empty
  `/pat/` is the last substitute's or the last search's pattern. An address outside `0..=last
  line` MUST fail with `Invalid range`; the range is the last two addresses, ordered.
- **R62.** The name MUST be a run of ASCII letters, or `&`, a run of `>` or `<` (the extra
  ones being the argument), or `!`. A name MUST resolve to the first entry of
  `EX_COMMANDS` whose full name starts with it and whose minimum length it reaches, or to
  `!`, `&`, `>`, `<`. An unknown name MUST fail with kind `ex-error`, `Not an editor
  command: LINE`. For `s`, `g`, `v` and their long names the argument is the rest with only
  leading blanks trimmed; otherwise trimmed on both sides.
- **R63.** A range with no name MUST go to its last line (line 1 for `:0`) as `G` does (a
  jump).
- **R64.** The supported commands (name, shortest form, edom command), each also runnable from
  `M-x` with its argument as a string and no range:

  | Ex | Command | Contract |
  |---|---|---|
  | `:w[rite] [file]`, `:w!` | `evil-write` | Write the buffer; with a file, write there (a buffer with no file visits it); an existing other file only with `!`; with a range those lines (to the buffer's own file only with `!`). |
  | `:up[date]` | `evil-update` | Write if modified. |
  | `:wq` | `evil-save-and-close` | Write, then as `:q`. |
  | `:x[it]`, `:exi[t]` | `evil-save-modified-and-close` | Write if modified, then as `:q`. |
  | `:wa[ll]` | `evil-write-all` | Write every modified buffer. |
  | `:q[uit]`, `:q!` | `evil-quit` | Close the window; from the last, quit, asking about unsaved changes. |
  | `:qa[ll]`, `:quita[ll]`, `:qa!` | `evil-quit-all` | Quit edom, asking about unsaved changes unless `!`. |
  | `:wqa[ll]`, `:xa[ll]` | `evil-save-and-quit` | Write every modified buffer, then quit. |
  | `:e[dit] [file]`, `:e!` | `evil-edit` | Visit a file; without one revert, refused with unsaved changes unless `!` (one undo step). |
  | `:r[ead] file`, `:0r` | `evil-ex-read` | Insert the file below the current line or the range's last; `:0r` above the first. |
  | `:pw[d]` | `evil-ex-pwd` | Show the buffer's directory. |
  | `:cd [dir]` | `evil-ex-cd` | Set the buffer's directory; without one, the home directory. |
  | `:b[uffer] name` | `evil-buffer` | Switch to the workspace's buffer of that name, or the only one whose name contains it. |
  | `:bn[ext]`, `:bp[revious]`, `:bN[ext]` | `evil-next-buffer`, `evil-prev-buffer` | Next/previous buffer of the workspace, count times. |
  | `:bd[elete] [name]`, `:bd!` | `evil-delete-buffer` | Remove the buffer; with unsaved changes after a yes, or at once with `!`. |
  | `:ls`, `:files`, `:buffers` | `evil-show-buffers` | List buffers: id, `%` current, `#` previous, `+` modified, name, line. |
  | `:ene[w]` | `evil-buffer-new` | A new empty buffer in the selected window. |
  | `:sp[lit] [file]`, `:vs[plit] [file]` | `evil-ex-split`, `evil-ex-vsplit` | Split the window; with a file, visit it there. |
  | `:new`, `:vne[w]` | `evil-window-new`, `evil-window-vnew` | Split and show a new empty buffer. |
  | `:clo[se]`, `:on[ly]` | `evil-window-delete`, `delete-other-windows` | |
  | `:s[ubstitute]/pat/rep/flags` | `evil-ex-substitute` | R65. |
  | `:&`, `:&&` | `evil-ex-repeat-substitute` | The last substitute on the range; `&&` keeps its flags. |
  | `:g[lobal]/pat/cmd`, `:g!`, `:v[global]/pat/cmd` | `evil-ex-global`, `evil-ex-global-inverted` | R66. |
  | `:norm[al] keys` | `evil-ex-normal` | Type each character as a key in normal state on each line of the range (current line by default), one undo step, after the command that asked has finished. |
  | `:noh[lsearch]` | `evil-ex-nohighlight` | Stop showing the last search's match count. |
  | `:sor[t][!] [inu]` | `evil-ex-sort` | Sort the range (all lines by default); `!` reverses; `i` ignores case, `n` by the first number, `u` keeps one of equal lines; another flag fails `Invalid argument: FLAGS`. |
  | `:d[elete] [x] [N]` | `evil-ex-delete` | Delete the range's lines (current by default) into register x (R123); N is that many lines from the range's end. |
  | `:y[ank] [x] [N]` | `evil-ex-yank` | Copy the range's lines into register x. |
  | `:pu[t] [x]`, `:pu!`, `:0put` | `evil-ex-put` | Put register x (the unnamed one by default, R123) on lines of its own below the current line or the range's last; above with `!` or after line 0. |
  | `:j[oin]` | `evil-ex-join` | Join the range's lines (current and next by default). |
  | `:>`, `:<` (repeated for more) | `evil-ex-shift-right`, `evil-ex-shift-left` | Shift the range by the shift width, once per character. |
  | `:m[ove] ADDR` | `evil-ex-move` | Move the range's lines below the line ADDR (`:m 0`, `:m $`, `:m 'a`). |
  | `:co[py] ADDR`, `:t ADDR` | `evil-ex-copy` | Copy them there. |
  | `:se[t] sw=N`, `:se sw?` | `evil-ex-set` | Set or show `shiftwidth` (`sw`). |
  | `:marks [names]` | `evil-show-marks` | List the marks, or those named. |
  | `:delm[arks] a`, `a-d`, `A`, `:delm!` | `evil-delete-marks` | Delete marks by name or range, or all lowercase marks of the buffer. |
  | `:reg[isters] [names]`, `:di[splay]` | `evil-show-registers` | R119. |
  | `:u[ndo]`, `:red[o]` | `evil-undo`, `evil-redo` | |
  | `:h[elp] [name]` | `evil-help` | As `describe-function`; without a name, ask. |
  | `:!cmd` | `evil-shell-command` | Run `/bin/sh` in the buffer's directory, which must be trusted; output to the echo area, or `*Shell Command Output*` when longer than a line. |

- **R65.** `:s/pat/rep/flags` MUST act on the range's lines (current line by default); the
  delimiter is the character after the name. An empty pattern MUST be the last substitute's,
  else the last search's quoted, else fail `No previous regular expression`. Flags: `g`
  every match of a line (else the first), `i` ignore case, `I` respect case (otherwise case
  matters only when the pattern has an upper-case letter), `c` confirm each, `n` only count
  (`N matches`), `e` no error when nothing matches, `&` keep the last flags; digits and
  spaces are accepted; any other flag MUST fail `Trailing characters: FLAGS`. In the
  replacement `&` and `\0` are the match, `\1` to `\9` the groups, `\n` and `\r` a line
  break, `~` the previous replacement, `\u` `\l` `\U` `\L` `\E` change case. No match MUST
  fail `Pattern not found: PAT`. All replacements MUST be one undo step. `:s` alone (or with
  flags) repeats the last substitute.
- **R66.** `:g/pat/cmd` MUST run `cmd` (an ex command) on every line of the range (all lines
  by default) that the pattern matches, `:g!` and `:v` on those it does not; without a
  command it shows the lines; `:g/pat/normal keys` types the keys on each; one undo step.
- **R67.** With `c`, each match MUST be asked about in the minibuffer (`Replace with TEXT
  (y/n/a/q/l)? `, requiring one of `y`, `n`, `a`, `q`, `l`): `y` replace and go on, `n` skip,
  `a` this and the rest, `l` this and stop, `q` or leaving the prompt stop; the accepted ones
  are then replaced together.
- **R68.** Regular expressions on the ex line MUST be Emacs syntax translated to the engine's
  (`Invalid regexp: PAT` on failure).
- **R69.** In a PDF buffer a number is a page (`:12`) and `:w FILE` writes a copy of the PDF
  (the PDF part's specification).

### Miscellany

- **R70.** `C-d` and `C-u` MUST move point by half of `window_lines()` (or the count in
  lines) and ask the host to scroll as much; `<next>`/`<prior>` scroll one line keeping
  point at its place on screen.
- **R71.** The shift width MUST default to 4 and is the editor's, set by `:set`.
- **R72.** `SPC q q` and `:qa` MUST request quitting from the host (`request_quit`); a host
  without a window ignores the request.

### `.` repeat

- **R80.** A unit MUST become the last change when the editor is idle again in normal state
  (no pending keys, operator, read, count, describe-key reading, not in insert state; a
  unit goes on through visual state to the command that acts on the selection), the
  transaction log grew by an edit its keys made (not a prompt's input, not a Lisp
  command's, not a revert from disk) or by one of a Lisp command it ran (R133), and the
  unit is not tainted. A unit is tainted when it started in insert state or with a prompt
  open, typed into a password prompt, a question only the owner answers or a prompt that
  opened by itself (R134), ran the ex line (`:`; Vim's `.` does not repeat it, `@:`
  does), ran an `external` command or a guarded package's command (native or Lisp; not
  one declared `Ignore`, R132), had a key typed for another principal (R105), or was a
  repeat (EV-0035).
- **R81.** `.` MUST make the last change again under one fresh held undo group (one undo
  step; the edits of a Lisp command it runs keep their own step, as R7 says), with its
  count: the counts typed in normal state anywhere in the change (before the operator,
  before its motion or text object, after a register's name) MUST be recorded as one
  count, their product (`2d3w` is 6 and `dw`), and a count given to `.` MUST replace that
  whole count from then on (`d2w` then `3.` deletes three words, `3..` three more; Vim's).
  After the replay the state is normal. With no last change it MUST say `Nothing to
  repeat`.
- **R82.** Within keys a command types there and then (`:normal` inside another
  command, spec/input/kmacro.md#R126), a replay MUST stop at a key that would run a Lisp
  command; elsewhere, `:normal` at the top included (a scheduled playback), a change that
  ran one is played as R133 says.

### `.` as Vim's (EV-0035)

- **R129.** `i`, `a`, `I`, `A`, `o`, `O` and `R` with a count N MUST, when insert state is
  left, put the text typed in that visit N - 1 times more: at point for `i`, `a`, `I`, `A`;
  each on a new line below, indented as `o` indents, for `o` and `O`; over the text after
  it for `R` (R130). The copies MUST join the visit's undo step and be at most R92's 10000
  copies and 64 MiB. `.` repeats them with the count (`3ix<ESC>` then `.` inserts three
  more, `2.` two).
- **R130.** `R` (`evil-replace-state`) MUST enter replace state, insert state in which each
  character typed replaces the character at point, or is added at a line's end (`RET`
  breaks the line); `DEL` MUST put back the character last typed over (take away one
  added) and, before what was typed, only move point back. Leaving it is leaving insert
  state.
- **R131.** A change made in visual state MUST be recorded as the extent of the selection
  the command that acted on it saw, and the keys from that command on (`d`, `U`, `>`,
  `cX<ESC>`, `Ifoo<ESC>`, `rx`, `J`, `p`, a count typed before it); `.` MUST select, from
  point, as much in the same visual state and type those keys (Vim's `visual-repeat`):
  characters within one line, as many characters; characters over several lines, as many
  lines and on the last one up to the same column; lines, as many lines; a block, as many
  lines and columns, or to every line's end after `$`. Each MUST stop at the buffer's last
  line and at a line's last character. A count given to `.` MUST NOT change a visual
  change, as in Vim.
- **R132.** In insert state, the register's name after `C-r` and a command declared
  `Change` (evil's `evil-declare-change-repeat`: `Editor::evil_declare_repeat`,
  `Ed::evil_declare_repeat`; edom declares `yank`, `yank-pop` and
  `company-complete-selection`) MUST be recorded as the changes to the text they made around
  point, and `.` MUST make those changes again relative to point instead of typing their
  keys, as Vim records the text inserted (`C-r a` puts again what `a` held then). A
  command declared `Ignore` (`completion-at-point`, `company-select-next`,
  `company-select-previous`, `company-abort`) MUST be left out of the change and
  MUST NOT taint it. Every other key MUST be recorded as typed (`DEL`, `C-w`, `RET`, a key
  of a Lisp command).
- **R133.** A unit that ran an owner's Lisp command (not `external`, not a guarded
  package's) MUST become the last change once the log holds an edit of an invoke its keys
  started (the session says which invoke a key started, `Editor::evil_lisp_invoked`),
  unless a later unit became the last change first. `.` of such a change MUST play its
  keys, the count first, as a keyboard macro (spec/input/kmacro.md R20, R27 to R31, R52,
  R53, R60): after the `.` command, the session running each Lisp command and the keys
  after it waiting for it; inside a playing macro its keys are spliced (kmacro R21);
  within `:normal`, R82. A visual change's extent is selected before. When the playback
  ends, R104 applies. Keys recorded as changes (R132) are typed as keys there.
- **R134.** The keys a unit typed into a prompt one of its own keys opened MUST be
  recorded and typed again by `.`, so the prompt gets the answer given then; a prompt's
  input is not itself a change. Keys typed into a password prompt (`Prompt::secret`), a
  question only the owner answers or a prompt that opened by itself
  (spec/input/minibuffer.md R76) taint the unit (R80).
- **R135.** The keys `:normal` types MUST be recorded line by line as units of their own,
  as Vim's are (after `:normal x`, `.` deletes a character); a line's keys left in insert
  state are ended as by `ESC` and recorded. `.` typed by `:normal` (`:normal .`,
  `:2,4normal .`) MUST repeat the last change on each line, within `:normal`'s undo step.
- **R136.** `C-w` in insert state (`evil-delete-backward-word`) MUST stop once where the text
  typed in the visit began, as Vim's does: `.` of `ifoo<C-w>bar<ESC>` deletes only the
  `foo` it typed.
- **R137.** `J` in visual state MUST join the selected lines, at least two.

### The expression register (EV-0037)

- **R144.** `"=` followed by `p` or `P` (with a count before `p` or `P`, `"=3p`), `@=`
  (with a count, `2@=`) and `C-r =` in insert state MUST read an expression in a prompt
  `=` (history `expression`), and `C-r =` in a prompt MUST read it in that prompt's own
  line: the input and point are put aside, the label says `=`, `RET` (`exit-minibuffer`,
  `exit-minibuffer-with-input`) evaluates the line and gives the prompt its input, point
  and label back, and `C-g` (`minibuffer-keyboard-quit`) gives them back unchanged and
  keeps the prompt open. The expression MUST be evaluated in the owner's control Lisp as
  `eval-expression` evaluates (`control-eval-register`, one invoke under the invoke
  budget; the editor goes on meanwhile, spec/lisp/runtime.md#R20), and its value used as
  text: a string as it is, a character as itself, void as nothing, any other value as
  `display` prints it, several values separated by spaces. `p`/`P` put it as a register
  of characters, or of lines when it ends with a line break, in the buffer the put was
  typed in; `C-r =` inserts it at point (in insert state it is part of the insert, R116;
  in a prompt its last line break is dropped and others become spaces); `@=` types it as
  keys, read as `@a` reads a register (R121). An empty expression evaluates nothing.
- **R145.** Only the owner MAY use the expression register: naming it, the prompt's
  action (`evil-expression-eval`) and the answer (`evil-expression-value`) MUST be
  refused with `effect-denied` for a guarded package, remote control (the commands
  evaluate, SEC-0088) and a Lisp command; the prompt `=` is owner-only (no Lisp types
  into or accepts it, as `M-:`'s), without the typed-ahead delay of spec/input/
  minibuffer.md#R76 (the owner's own key opened it); `evil-expression-eval` runs only
  for the prompt `=` that is open; the answer is taken only from the owner's
  `control-eval-register` with the number the core chose for that expression (63 random
  bits), and any other number is ignored. While a macro plays keys from the kill ring's
  newest entry or the pasteboard (`@"`, `@+`, `@*`; another program may have written
  them), the expression register MUST be refused (`effect-denied`, `A macro played from
  the kill ring or the pasteboard may not use the expression register: ...`). `C-r =` in
  a password prompt MUST be refused (`The expression register is not used in a password
  prompt`).
- **R146.** A value longer than 64 KiB (UTF-8 bytes) MUST NOT be used (`The expression's
  value is longer than 64 KiB: it was not used`); the Lisp side refuses to send one
  (`the value is longer than 64 KiB`). An expression longer than 64 KiB MUST NOT be sent.
- **R147.** `C-g` (`keyboard-quit`) MUST forget an expression that waits for its value
  (the host cancels its invoke, spec/lisp/runtime.md#R33); a value that comes for a
  forgotten expression, or more than 10 s (editor's monotonic clock) after it was sent,
  MUST NOT be used (the second says `The expression's value came too late: it was not
  used`).
- **R148.** An expression that fails (it does not read, it signals, its value does not
  print) MUST put nothing and say `The expression failed: WHY`.
- **R149.** With no control Lisp (`control-eval-register` is not defined: `--no-lisp`, the
  runtime not started or gone), naming `=` (`"=`, `@=`, `C-r =`) MUST fail with `no-lisp`
  `The expression register needs the control Lisp, which is not running` before any
  prompt opens; when the runtime goes while a value is awaited, the echo area MUST say
  `The Lisp runtime stopped: the expression was not evaluated`.
- **R150.** Naming `=` for a command that writes (`"=yy`, `"=dd`) MUST fail with
  `register-error` `Register = is read-only` before the buffer changes (R116); visual
  state's `p` and any other reader of `=` MUST fail with `register-error` `The
  expression register (=) is read by p and P in normal state, C-r = and @=: not here`.

### Operators added since

- **R83.** In normal state `gu`, `gU` and `g~` MUST be operators (EV-0032): on what the
  motion or text object covers (lines: from the first line's start to the last line's
  end) they lower, raise or switch the case of every letter and leave point at the start
  of what they covered. Their last key typed while one is pending (`guu`, `gUU`, `g~~`), or
  the whole key again (`gugu`), MUST act on the current line and `count - 1` below it. In
  visual state `u`, `U`, `~` (the same commands) act on the selection (R43).
- **R84.** In normal state `>` and `<` MUST be operators on lines (EV-0032): the lines the
  motion or text object touches are shifted once by the shift width, right (blank lines
  left alone) or left (removing at most that many blanks), and point goes to the first
  non-blank of the first line. `>>` and `<<` MUST act on the current line and `count - 1`
  below it. In visual state they act on the selection, a count times (R43).
- **R85.** Evil's word class (R15, the Terms) MUST include `_`, as Vim's `iskeyword` does;
  Emacs's word motions (spec/emacs-editing.md R30) MUST NOT, `_` being a symbol character
  there. Each follows its own model.
- **R86.** Every name of `EX_COMMANDS`, typed at any length from its minimum to its full
  length, MUST reach the minimum of no other entry that starts with it, so that R62's
  "first entry" never decides between two: the minimums are Vim's, and a name Vim has
  that edom lacks (`:n`, `:p`, `:ma`) is unknown rather than another command.

### The state machine

- **R87.** A buffer's evil state MUST be one of `Normal`, `Insert`, `Visual { linewise:
  false }`, `Visual { linewise: true }`, `VisualBlock`; beside it the editor holds at most
  one of: a pending operator, a pending character read, a count being typed. The only
  transitions are: `Normal` → `Insert` (`i`, `a`, `o`, `O`, `I`, `A`, `c`, `s`, `S`, `C`,
  a click into a page's field), → a visual state (`v`, `V`, `C-v`); `Insert` → `Normal`
  (`ESC`, R4); a visual state → `Normal` (`ESC`, the same key again, an operator, R42), →
  another visual state (R40), → `Insert` (block `I`/`A`, `c`); any state → `Normal` when
  evil is turned on (R1) and when the buffer is restored from the session. A pending
  operator MUST exist only in `Normal`; a character read MUST end with the next key
  (R17); entering `Insert` or a visual state MUST clear a pending operator, a character
  read and a count. Any other combination (an operator pending in `Insert`, a count kept
  into `Insert`) is a bug that
  `core/tests/evil.rs::any_key_sequence_can_be_undone`'s generator SHOULD find.
- **R88.** `C-g` (`keyboard-quit`) with an operator, a count or a character read pending
  MUST cancel them and change no text, and MUST leave the evil state as it was: it is not
  `ESC`, and a visual state stays.
- **R89.** When a key moves the keyboard away from edom (a click into a page's field, a
  terminal's program taking the keys, a prompt opening) while an operator, a count or a
  character read is pending, they MUST be cancelled, as a change of buffer cancels them
  (R3); a key typed after the keyboard comes back MUST NOT complete them.
- **R90.** `ESC` on a web page MUST follow WV-0062 (60cf1c73): in insert state with the
  page's field focused, `ESC` MUST go to normal state without the page receiving the key
  and without the field losing its focus (its suggestion lists stay); in normal state
  `ESC` MUST be the page's. In a terminal `ESC` MUST leave insert state unless a
  full-screen program runs, and from normal state reach the program (TERM-0022).

### Bounds and units

- **R91.** A count MUST be the prefix argument saturated to `usize` (non-positive counts
  being none, `count_of`); combined counts (R10) MUST multiply saturating. A count larger
  than what it counts over MUST act as the largest that applies (`99999j` to the last
  line, `99999x` to the line's end, `99999ap` to the buffer's last paragraph), and every
  loop over a count MUST stop at the first step that moves or changes nothing, so a key's
  time is bounded by the buffer's size, never by the count (spec/commands.md R79).
- **R92.** Text a count makes (`p`, `P`, block paste, `r`, `.`) MUST be cut as R31 says:
  at most 10000 copies and 64 MiB (bytes, UTF-8) in one command, one undo step.
- **R93.** An ex address number MUST saturate at `2^63 - 1` and offsets add saturating;
  then R61's range check applies (`Invalid range`), never an overflow.
- **R94.** An ex line MUST be at most 64 KiB (bytes, UTF-8); a longer one MUST fail with
  `ex-error` ("the line is too long") and run nothing.
- **R95.** Patterns on the ex line MUST compile with the `regex` crate's linear-time engine
  and its default size limit; a pattern past that limit MUST fail `Invalid regexp: PAT`.
  `:s` MUST compute every replacement before changing the buffer and MUST fail with
  `ex-error` ("the substitution would make more than 64 MiB") and change nothing when the
  result would grow the buffer by more than 64 MiB.
- **R96.** `:g` MUST match at most 100000 lines in one run; past that it MUST fail with
  `ex-error` ("`:g` matched more than 100000 lines") before running anything. `:normal`
  (directly or under `:g`) MUST NOT nest more than 8 deep: `:normal` keys that run
  `:normal` again at depth 8 MUST fail with `ex-error` and leave the keys after it untyped.
  A `:g` run by the command of a `:g` MUST fail with `ex-error` `Cannot do :global
  recursive`, as Vim's does, so one line's time is not multiplied by another `:g`.
  `.` MUST NOT be part of a recorded change (a replay is tainted, R80), so a replay never
  replays itself.
- **R97.** Block columns (R40, R44) MUST be counted in characters (Unicode scalar values),
  a tab and a wide (East Asian wide or fullwidth) character each being one column; a
  combining character MUST NOT be split from its base by a block's edge.

### Principals

- **R98.** A guarded package and remote control MUST run evil's motions, text objects,
  operators that only edit, and ex commands that only edit the buffer (`:s`, `:d`, `:m`,
  `:j`, `:>`, `:sort`, ...); the ex line MUST take the class and the principal check of
  each command it runs, so `:w FILE`, `:r FILE`, `:e`, `:!`, `:cd`, `:q`, `:qa`, `:normal`
  and mark jumps to another buffer MUST be refused for them unless granted (029e2eb8,
  SEC-0091).
- **R99.** What evil's `y`, `d`, `c`, `x` store for remote control or a guarded package MUST
  NOT reach the system pasteboard (spec/emacs-editing.md), and `p` run for them MUST NOT
  read a kill ring entry the owner copied from the pasteboard (a password manager's
  item among them) unless that principal put it there.
- **R100.** The keys `.` and `:normal` type MUST go through `handle_key` (R31's question
  delay included) and MUST NOT answer a prompt they did not open; a prompt they left open
  MUST be aborted when they end (`evil_run_pending_normal`), so the owner sees no prompt
  half-answered by a replay.

### Second hardening pass (2026-11-21)

- **R102.** R95's 64 MiB MUST bound one ex line as a whole, not each command it runs:
  the text every command `:g` runs on its lines adds (each `:s`, `:t`, `:co`, `:pu`,
  `:>`), together with what the keys `:normal` types add, MUST grow the buffer by at most
  64 MiB (bytes, UTF-8) in one line; the command that would pass it MUST fail with
  `ex-error` ("the line would make more than 64 MiB") before it changes the buffer, and
  `:g` stops there (§6's rule for `:g`). Without this, `:g/./s/$/TEXT/` with a 60 KiB
  `TEXT` grows a buffer by 100000 times 60 KiB (about 6 GB) in one command that a guarded
  package may run (R98: `:g` and `:s` only edit).
- **R103.** `:set shiftwidth=N` (`sw`) MUST take a decimal integer from 1 to 80; any other
  value MUST fail with `ex-error` `Invalid argument: sw=N` and leave the width as it was.
  `>` and `<` with a count, in visual state and as `:>>>`, MUST make at most R92's 64 MiB
  of blanks in one command (`block::shift_lines`).
- **R104.** `.` MUST end as `:normal` does (R100): a prompt its replayed keys left open
  MUST be aborted when the replay ends (for a change played as a keyboard macro, R133,
  when the playback ends), and a pending operator, count or character read cancelled, so
  the owner is never left in a prompt half-answered by a replay.

### Hardening, third pass (2026-11-22)

- **R105.** The last change (R80) MUST belong to the principal whose keys made it. A unit
  typed by remote control's `keys` (spec/platform/remote-control.md), or fed through key
  dispatch for any principal other than the owner, MUST NOT become the owner's last
  change: either it is not recorded, or `.` replays it for that principal and holds it to
  that principal's checks (spec/security/principals.md#R44's owner-only buffers among
  them). Otherwise a client's `ciwTEXT<escape>` becomes the owner's next `.`, which types
  TEXT as the owner into whatever buffer he is in, one only he may edit included.
- **R106.** `u`, `C-r` and `:undo`/`:redo` (`evil-undo`, `evil-redo`) are held to
  spec/input/commands.md#R97 as `undo` and `redo` are.

### Hardening, seventh pass (2026-11-24)

- **R138.** While `.` types a change again inline (R81; not played as a keyboard macro,
  R133), a key whose command, looked up when it is typed again, is `external` or a guarded
  package's MUST stop the replay before that command runs, saying `The repeat stopped at
  key N (KEY): it would run NAME, which acts outside this buffer`; what the keys before it
  did stays, in the replay's undo step. The class at record time (R80) is not enough: the
  keys are looked up again in the buffer `.` is typed in, where they may be bound to
  something else (`s` of `sX<ESC>` is `magit-stage` in a magit buffer).
- **R139.** Text a marked pasteboard item put (a password manager's: `"+p`, `C-r +`,
  `C-r "`, `p` or `C-y` while it is the newest kill; spec/input/emacs-editing.md#R25,
  R29) MUST NOT be kept anywhere `.` or a register reads it back: not in the `.` register
  (R116), not as a recorded edit of the change (R132), not in the unit. A change that put
  one MUST be recorded as its keys (so `.` puts what the register holds then, nothing once
  the item is gone) or not at all.
- **R140.** `+` and `*` MUST hold a marked item only while it is the kill ring's newest
  entry and has not been put: a yank of it by any command (`p`, `C-y`, `C-r "`), another
  kill, or the front end reporting the pasteboard empty or changed MUST make them read it
  no more (spec/input/emacs-editing.md#R29's "kept for one yank and dropped when anything
  else is killed"). An unmarked item MAY stay as edom last heard of it (§10).
- **R141.** `DEL` in replace state (R130) with a count N MUST cost the editor thread time
  and memory in proportion to at most the characters typed over in this visit and point,
  not to N: `C-u 999999999999 DEL`, or `delete-backward-char` with that prefix argument
  run by a guarded package or remote control (an edit-only command,
  spec/security/principals.md) while the owner is in replace state, MUST return at once.
- **R142.** The edits `.` counts as a unit's Lisp command's (R133) MUST be those of the
  invoke the session started for that key's command, matched by more than "the next invoke
  started": an invoke of a timer, a hook or a remote client started first, or one started
  after the runtime restarted with its ids begun again, MUST NOT make a unit the last
  change.
- **R143.** `.` of a change that ran a Lisp command plays a keyboard macro (R133): it MUST
  be refused for any principal but the owner, whatever was granted, as every macro
  command is (spec/input/kmacro.md#R70).

### Hardening, eighth pass (2026-11-24)

- **R151.** A value of the expression register that comes after the owner has moved on
  MUST NOT be used somewhere else than where it was asked for. `@=`'s value MUST be typed
  only while the selected buffer is the one `@=` was typed in, in the evil state it was in,
  with no prompt open and no key sequence, prefix argument, operator or register pending,
  and no playback the owner started since (else it is not used, saying `The expression's
  value came after you went on: it was not typed`); `"=p`'s MUST NOT take the place of a
  register the owner named since (`"a` typed while the value was awaited stays `a`'s);
  `C-r =`'s in insert state MUST be inserted only while that insert visit goes on (else
  not used, saying so), and only it is noted for the `.` register.
- **R152.** An expression read in a prompt's own line (`C-r =` in a prompt, R144) MUST be
  evaluated only for keys the owner typed at the top: a key a playback types (`@a`,
  `:normal`, `@:`, `.` played as a macro) or an inline `.` types MUST NOT send it; the
  playback MUST stop there as at the prompt `=` (spec/input/kmacro.md#R52), and an inline
  `.` as R138 says. The Lisp command a native command hands on (`control-eval-register`,
  and any other `then_run_lisp`) MUST pass the same checks a command looked up by a key
  passes (spec/input/kmacro.md#R60, R138).
- **R153.** The prompt `=` closing without its action (`C-g`, `ESC`, a prompt that took its
  place) MUST forget what it was read for, and `evil-expression-eval` MUST run only as the
  action of the prompt `=` being accepted. `C-g` in a prompt (`minibuffer-keyboard-quit`)
  MUST forget a value awaited as `keyboard-quit` does (R147).
- **R154.** When the owner's control Lisp ends without being dropped (it crashed, it was
  killed), an awaited value MUST be forgotten saying R149's message, and naming `=` MUST
  fail with `no-lisp` until a runtime defines `control-eval-register` again.

### Hardening, ninth pass (2026-11-24)

- **R155.** `control-eval-register` is the owner's name. While it is not defined (R154: the
  owner's runtime ended; before the owner's runtime has defined it), a guarded package
  MUST NOT define a command of that name (`not-allowed`, as spec/input/commands.md#R94),
  and naming `=` MUST hand the expression's text only to a `control-eval-register` whose
  package is the owner's: never to another principal's, which would read what the owner
  typed at `=`.
- **R156.** R151's "no prefix argument, operator or register pending" is checked when the
  value comes: `@=`'s value MUST NOT be typed while a prefix argument (`C-u`), a count, an
  evil operator (`d`, `c`, `y`, ...) or a register (`"a`) the owner typed after `@=` is
  pending, so the value's keys never become the motion of an operator the owner began.

## 5. State and persistence

In memory: the current buffer's state and anchor and the other buffers' (non-normal ones),
the pending operator and count, the character read, the last find, the register's linewise
or block flag, the registers (R110; not saved, R126), the register named for the next
command, the text of the insert visit being typed and where it began, an insert's count
(R129), replace state's characters typed over (R130), the unit (its keys, counts, the
visual extent, the Lisp invokes it started) and the last change, a change that waits for
its Lisp command's edits (R133), the commands' declared repeat types (R132), the marks and jump list, the ex state (last
substitute, shift width, buffers' directories, `:!` jobs, pending `:normal` runs). Saved
with the session: global marks (path, line, column when their buffer is gone) and buffers'
marks. States are not saved: restored buffers start in normal state. The ex history `ex` is
the minibuffer's history (spec/minibuffer.md).

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `ex-error` | `Not an editor command: LINE` | R62 |
| `ex-error` | `Invalid range`, `Mark not set`, `Pattern not found: PAT`, `No previous regular expression`, `Invalid regexp: PAT`, `Trailing characters: FLAGS`, `Invalid argument: FLAGS` | R61, R65, `:sort` |
| `mark-not-set` | (mark name) | R46 |
| message | `Nothing to repeat` | R81 |
| message | `The repeat stopped at key N (KEY): WHY`, as kmacro R25 words it (a Lisp command that failed, a key bound to nothing, `you did not let it run NAME`; inline, `it would run NAME, which acts outside this buffer`) | R133, R138 |
| `ex-error` | `the line is too long` | R94 |
| `ex-error` | `the substitution would make more than 64 MiB` | R95 |
| `ex-error` | ``:g` matched more than 100000 lines`` | R96 |
| `ex-error` | `:normal nested too deeply` | R96 |
| `effect-denied` | (principals') | R98, an ex command a guarded package or remote control may not run |
| message | `No comment syntax is known for this buffer (set-comment-syntax sets one)` | R54 |
| message | `KEYS is undefined` | R6 (spec/keymaps.md) |
| `ex-error` | `Invalid argument: sw=N` | R103 |
| `ex-error` | `the line would make more than 64 MiB` | R102 |
| `register-error` | `Invalid register name: C`, `Register C is read-only`, `No previous command line`, `The expression register (=) is read by p and P in normal state, C-r = and @=: not here` | R111, R116, R122, R150 |
| `effect-denied` | `PRINCIPAL may not use the expression register: it evaluates as you`, `The expression register is used from keys, not for a Lisp command`, `A macro played from the kill ring or the pasteboard may not use the expression register: ...`, `The expression register is not used in a password prompt` | R145 |
| `no-lisp` | `The expression register needs the control Lisp, which is not running` | R149 |
| message | `The expression failed: WHY`, `The expression's value is longer than 64 KiB: it was not used`, `The expression's value came too late: it was not used`, `The Lisp runtime stopped: the expression was not evaluated` | R146 to R149 |
| `register-error` | (a marked pasteboard item or another principal's kill played as keys) | R117, R124 |
| `effect-denied` | `PRINCIPAL may not read the pasteboard: only the owner's commands use the + and * registers` | R117 |
| message | `Nothing in register C`, `Nothing to paste` | R118, R120 |
| `ex-error` | `Nothing in register C`, `No registers hold anything` | R123, R119 |

After an `ex-error` the buffer, point, marks, register and state MUST be as before the
line ran, except that `:g` keeps what the lines before the failing one changed (one undo
step).

## 7. Security

Evil acts as the owner. The expression register evaluates the owner's text with the
owner's rights, so only the owner's keys reach it (R145): its prompt is owner-only, its
answer is taken only from the owner's own `control-eval-register` with a number only that
invoke knows, and keys a macro plays from text another program may have written cannot use
it. `.` never repeats an `external` command (R80, and R138 when its
keys are bound otherwise where it is typed), since a replay is nobody's decision, nor a guarded package's command (native or Lisp) or a change another
principal typed (R105); it repeats the owner's own Lisp commands through the keyboard
macro player (R133), which holds its keys to kmacro R52, R53 and R60, and never types into
a password prompt or a question only the owner answers (R134). `:!` runs a program only in a directory the owner trusts
(`trust-directory`) and is `external`; `:w`, `:e`, `:r`, `:x` touch files and are `external`.
Untrusted input is the text in buffers (bounded scans: the tag object looks within a window
and a bounded number of steps) and ex lines typed or replayed by the owner.

By attacker (docs/threat-model.md):

- **A guarded package** (its commands, hooks, timers) and **remote control** reach evil
  only through commands checked as R98 says: motions, objects and editing operators, the
  ex line's editing commands; never `:w`, `:r`, `:e`, `:!`, `:cd`, `:q`, `:normal`, or a
  jump to another buffer's mark, unless granted. Their kills stay off the pasteboard and
  they cannot paste what the owner copied (R99). Their counts and ex lines are bounded
  (R91 to R96), and what one ex line adds to a buffer is bounded as a whole (R102), not per
  command `:g` runs.
- **A web page or a terminal program** with the keyboard never sees evil's state or
  register; ESC is split between edom and the page or program as R90 says, so a page
  cannot keep edom in insert state or take ESC from it.
- **A guarded package squatting a name**: the expression register's command is the
  owner's alone, defined or not (R155).

The tests of R98, R105, R133, R145 and R152 name the principal inside the core
(`run_command_for_invoke_by` with a principal, `with_principal`, `lisp_command` with a
package's name); none sends the request through the Lisp host, which is where the
principal is decided (D-E7).

## 8. Performance

Key handling in evil is on the editor thread with no Lisp; a state change switches layers
(seven `set_everywhere` calls) and a buffer change does one map insert and removal. The
tag object's search is bounded so a key in a large buffer costs a bounded amount
(`core/tests/evil_addons.rs::a_large_buffer_is_not_scanned_for_a_small_edit`). The cost
evil adds to a key in insert state has not been measured (EV-0001).

- **R101.** A key in normal or visual state MUST cost the editor thread at most 1 ms
  (editor's monotonic clock, release build) in a buffer of 10 MB with lines under the
  long-line limit, for every motion and text object other than `:g`, `:s` and `:sort`
  over the whole buffer; the tag object's scan stays within `TAG_WINDOW` (20000
  characters) and `TAG_STEPS` (400000 steps) (`core/src/evil/textobj.rs:251`).

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `core/tests/evil.rs::a_new_editor_has_evil_off`, `core/tests/evil.rs::evil_can_be_turned_on_and_off`, `core/tests/evil.rs::each_state_enables_its_layers` |
| R2 | `core/tests/emacs_keys.rs::evil_mode_turns_evil_on_and_off_at_run_time` |
| R3, R8 | `core/tests/evil_buffers.rs::each_buffer_has_its_own_state_and_a_new_one_starts_in_normal_state`, `core/tests/evil_buffers.rs::a_visual_selection_is_still_there_on_return`, `core/tests/evil_buffers.rs::two_windows_on_one_buffer_share_the_state_and_the_head_is_the_selected_windows_point`, `core/tests/evil_buffers.rs::what_is_in_flight_is_cancelled_when_the_current_buffer_changes`, `core/tests/evil_buffers.rs::a_prompt_has_its_own_state_and_the_buffer_below_keeps_its_own`, `core/tests/evil_buffers.rs::removing_the_current_buffer_arrives_in_the_next_ones_own_state` |
| R4 | `core/tests/evil.rs::escape_returns_to_normal_and_cancels_pending_keys`, `core/tests/evil.rs::leaving_insert_state_does_not_move_the_cursor_back` |
| R5 | `core/tests/evil.rs::point_stays_on_a_character_in_normal_state` |
| R6 | `core/tests/evil.rs::unbound_printable_keys_do_not_insert_outside_insert_state`, `core/tests/evil.rs::insert_state_keeps_the_emacs_and_lisp_bindings`, `core/tests/evil.rs::insert_state_types_like_emacs` |
| R7 | `core/tests/evil.rs::a_visit_to_insert_state_is_one_undo_step`, `core/tests/evil.rs::separate_visits_and_commands_are_separate_steps`, `core/tests/evil.rs::lisp_edits_keep_their_own_undo_steps`, `core/tests/evil_buffers.rs::undo_steps_do_not_span_a_visit_elsewhere`, `tests/integration/tests/evil.rs::undo_reverts_a_lisp_command_and_then_the_insert_visit` |
| R10, R12 | `core/tests/evil.rs::character_and_line_motions_take_counts`, `core/tests/evil.rs::delete_with_motions_and_counts`, `core/tests/evil.rs::counts_larger_than_the_buffer_are_clamped`, `tests/integration/tests/evil.rs::a_count_in_normal_state_reaches_lisp_commands` |
| R11, R13 | `core/tests/evil.rs::line_operators`, `core/tests/evil.rs::change_and_yank_with_motions` |
| R15 | `core/tests/evil.rs::word_motions`, `core/tests/evil.rs::line_and_buffer_motions`, `core/tests/evil.rs::find_motions_read_a_character`, `core/tests/evil.rs::percent_jumps_between_brackets`, `core/tests/evil.rs::multi_byte_characters_are_single_characters`, `core/tests/evil.rs::a_trailing_newline_makes_a_last_empty_line` |
| R16 | `core/tests/evil_marks.rs::c_o_and_c_i_walk_the_jump_list`, `core/tests/evil_marks.rs::searches_and_matching_brackets_are_jumps`, `core/tests/evil_marks.rs::quote_quote_goes_back_to_before_the_latest_jump`, `core/tests/evil_marks.rs::a_jump_to_a_definition_is_on_the_jump_list` |
| R17 | `core/tests/evil.rs::find_motions_read_a_character`, `core/tests/evil.rs::delete_with_find_motions` |
| R20 to R24 | `core/tests/evil.rs::operators_with_text_objects`, `core/tests/evil_addons.rs::paragraph_and_tag_objects` |
| R25 | `core/tests/evil_addons.rs::indent_objects_cover_the_block_and_the_lines_around_it`, `core/tests/evil_addons.rs::indent_objects_and_blank_lines`, `core/tests/evil_addons.rs::indent_objects_select_lines_in_visual_state` |
| R30, R31 | `core/tests/evil.rs::paste_puts_characters_after_or_before_point`, `core/tests/evil.rs::the_register_is_the_kill_ring`, `core/tests/evil.rs::text_from_the_system_clipboard_is_the_next_thing_pasted`, `core/tests/evil.rs::single_key_edits`, `core/tests/evil.rs::join_lines` |
| R32 | `core/tests/evil_block.rs::visual_paste_replaces_the_selection` |
| R110, R112, R113 | `core/tests/evil_registers.rs::yanks_and_deletes_fill_vims_registers` |
| R113 | `core/tests/evil_registers.rs::numbered_registers_shift_to_nine_and_some_motions_always_fill_one` |
| R111, R112, R114, R115 | `core/tests/evil_registers.rs::named_registers_append_and_the_black_hole_keeps_nothing` |
| R111 | `core/tests/evil_registers.rs::a_count_may_come_before_or_after_the_register_and_the_name_is_for_one_command` |
| R111, R116, R118 | `core/tests/evil_registers.rs::bad_names_read_only_registers_and_empty_registers_fail_or_say_so` |
| R116 | `core/tests/evil_registers.rs::the_read_only_registers_hold_the_last_insert_ex_line_search_and_buffers` |
| R118 | `core/tests/evil_registers.rs::visual_paste_from_a_register_leaves_the_replaced_text_unnamed` |
| R117 | `core/tests/evil_registers.rs::plus_and_star_are_the_pasteboard_for_the_owner` |
| R119 | `core/tests/evil_registers.rs::registers_lists_what_each_register_holds` |
| R120 | `core/tests/evil_registers.rs::c_r_inserts_a_register_in_insert_state_and_in_a_prompt` |
| R121 | `core/tests/evil_registers.rs::a_recorded_macro_is_text_that_can_be_put_edited_and_yanked_back`, `core/tests/evil_registers.rs::any_register_plays_as_keys`, `core/tests/evil_registers.rs::a_register_that_types_an_unbound_key_or_too_many_stops_or_fails`, `core/src/evil/registers.rs::tests::keys_are_written_in_vims_notation`, `core/src/evil/registers.rs::tests::text_is_typed_as_vim_types_a_register`, `core/src/evil/registers.rs::tests::any_macro_round_trips_through_its_text` |
| R122 | `core/tests/evil_registers.rs::at_colon_repeats_the_last_ex_line_and_at_at_repeats_that` |
| R123 | `core/tests/evil_registers.rs::ex_put_delete_and_yank_take_a_register` |
| R117, R124 | `core/tests/evil_registers.rs::only_the_owners_commands_write_registers_and_read_the_pasteboard` |
| R125, R127 | `core/tests/evil_registers.rs::lisp_sets_registers_within_the_bound` |
| R128 | `core/tests/evil_registers.rs::a_secret_never_enters_a_register` |
| R40, R42 | `core/tests/evil.rs::visual_selections_follow_motions`, `core/tests/evil.rs::visual_operators`, `core/tests/evil_block.rs::c_v_enters_visual_block_and_says_so`, `core/tests/evil_block.rs::a_block_skips_lines_that_do_not_reach_it_and_dollar_runs_to_every_end`, `core/tests/evil_block.rs::a_block_is_deleted_yanked_and_pasted_as_a_block` |
| R41 | `core/tests/evil_block.rs::o_and_capital_o_go_to_the_other_corners` |
| R43 | `core/tests/evil_block.rs::replace_and_case_act_on_the_block`, `core/tests/evil_block.rs::shifting_moves_lines_and_blocks_by_the_shift_width` |
| R44 | `core/tests/evil_block.rs::block_insert_goes_to_every_line_that_reaches_the_block`, `core/tests/evil_block.rs::block_append_fills_short_lines_and_after_dollar_appends_at_each_end`, `core/tests/evil_block.rs::change_on_a_block_types_on_every_line`, `core/tests/evil_block.rs::insert_and_append_on_lines_and_characters`, `core/tests/evil_block.rs::deleting_before_the_column_deletes_on_every_line`, `core/tests/evil_block.rs::block_insert_with_a_count_and_dollar_append_and_dot`, `core/tests/evil_block.rs::linewise_insert_deletes_indentation_on_every_line`, `shell/src/keys.rs::tests::block_and_linewise_inserts_typed_as_the_app_gets_them` |
| R45, R47 | `core/tests/evil_block.rs::the_selection_marks_are_set_when_a_block_is_left`, `core/tests/evil_marks.rs::the_special_marks_are_kept`, `core/tests/evil_marks.rs::marks_follow_edits` |
| R46 | `core/tests/evil_marks.rs::a_mark_is_gone_to_exactly_or_by_its_line`, `core/tests/evil_marks.rs::marks_are_motions_for_operators` |
| R48 | `core/tests/evil_marks.rs::global_marks_go_to_their_file_and_survive_the_buffer`, `core/tests/evil_marks.rs::marks_are_kept_in_the_session` |
| R50 | `core/tests/evil_addons.rs::ys_surrounds_with_every_kind_of_pair`, `core/tests/evil_addons.rs::ys_takes_motions_text_objects_and_counts`, `core/tests/evil_addons.rs::yss_surrounds_the_line_and_linewise_motions_put_the_pair_on_lines_of_its_own`, `core/tests/evil_addons.rs::capital_s_puts_the_delimiters_on_lines_of_their_own`, `core/tests/evil_addons.rs::capital_s_in_visual_state_surrounds_the_selection`, `core/tests/evil_addons.rs::tags_and_function_names_are_read_key_by_key`, `core/tests/evil_addons.rs::ds_deletes_the_pair_around_point`, `core/tests/evil_addons.rs::dst_deletes_a_tag_pair`, `core/tests/evil_addons.rs::cs_changes_the_pair_around_point`, `core/tests/evil_addons.rs::add_then_delete_surround_is_the_identity` |
| R51, R54 | `core/tests/evil_addons.rs::gcc_and_gc_with_a_motion_toggle_line_comments`, `core/tests/evil_addons.rs::comments_go_at_the_common_indentation_and_blank_lines_are_left`, `core/tests/evil_addons.rs::gc_in_visual_state_gy_and_the_line_command`, `core/tests/evil_addons.rs::block_comments_wrap_each_line`, `core/tests/evil_addons.rs::the_comment_syntax_comes_from_the_file_name_or_is_set`, `core/tests/evil_addons.rs::comment_then_uncomment_is_the_identity` |
| R52 | `core/tests/evil_addons.rs::gl_puts_blanks_before_the_character`, `core/tests/evil_addons.rs::capital_gl_puts_blanks_after_the_character`, `core/tests/evil_addons.rs::slash_reads_a_text_to_align_on` |
| R53 | `core/tests/evil_addons.rs::every_add_on_edit_is_one_undo_step`, `core/tests/evil_addons.rs::dot_repeats_with_the_character_and_the_tag`, `core/tests/evil_addons.rs::visual_forms_are_repeated_over_as_much` |
| R60 | `core/tests/evil_ex.rs::colon_is_evil_ex_and_reads_a_line_with_history_and_completion`, `core/tests/evil_ex.rs::rret_runs_what_is_typed_not_the_first_completion`, `core/tests/evil_ex.rs::from_visual_state_the_line_starts_with_the_selection` |
| R61 | `core/tests/evil_ex.rs::ranges_take_numbers_dots_dollars_marks_patterns_and_offsets` |
| R63 | `core/tests/evil_ex.rs::a_range_alone_goes_to_its_line_as_a_jump` |
| R64 | `core/tests/evil_ex.rs::write_saves_writes_copies_and_refuses_to_replace_without_bang`, `core/tests/evil_ex.rs::quit_closes_the_window_and_from_the_last_asks_about_unsaved_changes`, `core/tests/evil_ex.rs::wq_and_x_write_then_quit`, `core/tests/evil_ex.rs::wall_writes_every_modified_buffer_and_wqall_quits`, `core/tests/evil_ex.rs::edit_visits_and_reverts`, `core/tests/evil_ex.rs::read_puts_a_file_below_the_line`, `core/tests/evil_ex.rs::pwd_and_cd`, `core/tests/evil_ex.rs::buffers_by_name_next_previous_delete_and_list`, `core/tests/evil_ex.rs::splits_with_and_without_a_file`, `core/tests/evil_ex.rs::sort_and_its_flags`, `core/tests/evil_ex.rs::line_commands_delete_yank_put_join_move_copy_shift`, `core/tests/evil_ex.rs::undo_redo_nohlsearch_set_registers_and_help`, `core/tests/evil_ex.rs::bang_runs_a_shell_command_only_in_a_trusted_directory`, `core/tests/evil_ex.rs::normal_types_keys_on_each_line_of_the_range`, `core/tests/evil_marks.rs::marks_are_deleted_by_name_range_or_all` |
| R65 | `core/tests/evil_ex.rs::substitute_with_flags_groups_and_ranges` |
| R66 | `core/tests/evil_ex.rs::global_runs_a_command_on_matching_lines` |
| R67 | `core/tests/evil_ex.rs::substitute_with_c_asks_about_each_match` |
| R70 | `core/tests/evil.rs::scrolling_moves_point_and_the_windows_first_line` |
| R72 | `core/tests/evil.rs::quit_is_a_request_to_the_host`, `tests/integration/tests/evil.rs::a_headless_session_ignores_the_quit_request` |
| R80, R81 | `core/tests/evil.rs::dot_repeats_the_last_change`, `core/tests/evil.rs::a_repeat_is_one_undo_step`, `core/tests/evil.rs::visual_and_lisp_changes_are_repeated`, `core/tests/evil_buffers.rs::an_insert_that_was_left_is_not_what_dot_repeats`, `core/tests/evil_buffers.rs::the_last_find_the_last_change_and_the_kill_ring_are_the_editors`, `core/tests/evil_dot.rs::operators_motions_and_text_objects` (Vim's results, `vim -u NONE -es`), `core/tests/evil_dot.rs::a_lisp_command_that_edits_nothing_or_acts_outside_is_not_the_last_change` |
| R81 | `core/tests/evil_dot.rs::counts_replace_the_whole_count_and_repeat_inserts` |
| R83 | `core/tests/evil.rs::case_operators` |
| R71, R84 | `core/tests/evil.rs::shift_operators` |
| R85 | `core/tests/evil.rs::evils_words_take_underscores_and_emacs_words_do_not` |
| R62, R86 | `core/src/evil/ex.rs::tests::names_resolve_as_vim_abbreviates_them`, `core/src/evil/ex.rs::tests::every_abbreviation_from_the_minimum_is_its_own_command` |
| (properties) | `core/tests/evil.rs::any_key_sequence_can_be_undone`, `core/tests/evil.rs::nothing_panics_on_an_empty_buffer`, `core/tests/evil_addons.rs::any_add_on_key_sequence_can_be_undone`; every command documented and bound: the distribution's every_evil_command_is_documented_and_bound, `core/tests/evil_addons.rs::every_add_on_command_is_documented_and_bound` |

Rules no test checks yet:

- R14 (`cw` and `ysw` exclude trailing blanks) is exercised inside `change_and_yank_with_motions`
  and the `ys` tests but not named alone.
- R31's paste limits (10 000 repeats, 64 MiB).
- R62's argument trimming for `s`/`g`/`v` versus other commands.
- R65's `\u \l \U \L \E`, `~`, `\n`/`\r` and the `e` and `&` flags, beyond what
  `substitute_with_flags_groups_and_ranges` types.
- R69 (PDF ex) belongs to the PDF tests (`core/tests/pdf.rs`).
- R82 (a replay within `:normal` stops at a Lisp command).

### Rules added in the hardening pass

| Rule | Test |
|---|---|
| R87 | `core/tests/evil.rs::each_state_enables_its_layers`, `core/tests/evil.rs::any_key_sequence_can_be_undone` (as a property, not the transition table) |
| R90 | `core/tests/web.rs::insert_state_gives_the_keyboard_to_the_page_and_escape_takes_it_back`, `core/tests/web.rs::with_evil_off_a_focused_field_has_the_keyboard_until_escape`, `core/tests/terminal.rs::escape_leaves_insert_state_unless_a_full_screen_program_runs`, `core/tests/terminal.rs::escape_leaves_insert_state_for_claude_code_and_reaches_it_from_normal_state` |
| R91 | `core/tests/evil.rs::a_huge_count_on_ap_stops_at_the_last_paragraph` (`ap`; the other loops by reading) |
| R94 | `core/tests/evil_ex.rs::an_ex_line_past_64_kib_runs_nothing` |
| R95 | `core/tests/evil_ex.rs::a_substitution_that_would_grow_past_64_mib_changes_nothing` (the size check; the regex limit is R49's) |
| R96 | `core/tests/evil_ex.rs::global_matches_at_most_100000_lines_and_does_not_nest`, `core/tests/evil_ex.rs::normal_running_normal_stops_at_depth_8` |
| R98 | `core/tests/principals.rs::the_ex_command_line_takes_the_class_of_what_it_runs` |

Untested (8): R88, R89, R92 (as R31), R93, R97, R99, R100, R101.

### Rules added in the second hardening pass (2026-11-21)

| Rule | Test |
|---|---|
| R103 | `core/tests/evil_ex.rs::undo_redo_nohlsearch_set_registers_and_help` (`:set sw=N` within range; the bound of 80 and the visual count's cut unchecked) |

Untested: R102, R104 (`evil_end_replay` aborts the prompt; no change both opens a prompt
and leaves it open), R126 (nothing writes registers to disk; no test reads a restart).

### Rules added in the third hardening pass (2026-11-22)

| Rule | Test |
|---|---|
| R105 | `core/tests/principals.rs::dot_repeats_only_a_change_the_owner_typed` |
| R106 | `core/tests/principals.rs::undo_and_redo_by_another_principal_leave_an_owner_only_buffer_alone` (`evil-undo`) |

### Rules added for `.` as Vim's (EV-0035)

Each table of `core/tests/evil_dot.rs` holds Vim 9's results for its cases.

| Rule | Test |
|---|---|
| R129 | `core/tests/evil_dot.rs::counts_replace_the_whole_count_and_repeat_inserts` |
| R130 | `core/tests/evil_dot.rs::operators_motions_and_text_objects` (`R`, `2R`) |
| R131 | `core/tests/evil_dot.rs::visual_changes_repeat_over_the_same_extent`, `core/tests/evil.rs::visual_and_lisp_changes_are_repeated` |
| R132 | `core/tests/evil_dot.rs::insert_state_edits_repeat_the_text_inserted`, `core/tests/evil_dot.rs::yanks_and_completions_in_insert_state_repeat_their_text` |
| R133 | `core/tests/evil_dot.rs::a_change_that_ran_a_lisp_command_is_repeated`, `core/tests/evil_dot.rs::a_lisp_command_that_edits_nothing_or_acts_outside_is_not_the_last_change`, `core/tests/evil.rs::visual_and_lisp_changes_are_repeated`, `tests/integration/tests/evil.rs::dot_repeats_a_change_that_ran_a_lisp_command` |
| R134 | `core/tests/evil_dot.rs::a_prompt_the_change_opened_is_answered_again` |
| R135 | `core/tests/evil_dot.rs::dot_in_macros_and_normal` |
| R136 | `core/tests/evil_dot.rs::insert_state_edits_repeat_the_text_inserted` |
| R137 | `core/tests/evil_dot.rs::visual_changes_repeat_over_the_same_extent` |

### Rules added in the seventh hardening pass (2026-11-24)

| Rule | Test |
|---|---|
| R133 | `core/tests/evil_dot.rs::a_guarded_packages_lisp_command_is_not_the_last_change` (the guarded-package clause) |
| R138 | `core/tests/evil_dot.rs::an_inline_dot_stops_before_a_key_that_now_runs_an_external_command` |
| R139 | `core/tests/evil_registers.rs::a_password_put_in_insert_state_is_kept_by_neither_dot_nor_the_dot_register` |
| R140 | `core/tests/evil_registers.rs::plus_forgets_a_password_once_it_is_put_buried_or_cleared`, `webview/src/mac.rs::tests::an_emptied_pasteboard_is_told_as_empty_text` |
| R141 | `core/tests/evil_dot.rs::a_huge_count_on_del_in_replace_state_returns_at_once` |
| R142 | `core/tests/evil_dot.rs::only_the_keys_own_invoke_makes_a_unit_the_last_change` |
| R143 | `core/tests/evil_dot.rs::a_dot_typed_for_another_principal_plays_no_macro` |

R138's guarded-package clause has no test of its own: the check is the one R133's names
(`command_package`, `principal_of_package`), tested there for recording.
### Rules added in the eighth hardening pass (2026-11-24)

| Rule | Test |
|---|---|
| R151 | `core/tests/evil_expression.rs::a_late_value_is_not_used_where_the_owner_went` (`@=` and `C-r =` in insert state; `"=p`'s register is unchecked) |
| R152 | `core/tests/evil_expression.rs::a_macro_does_not_evaluate_an_expression_typed_into_a_prompt` (the prompt's line; another Lisp command a native command hands on is unchecked) |
| R153 | `core/tests/evil_expression.rs::c_g_in_a_prompt_forgets_an_awaited_value` (`C-g` in a prompt; `evil-expression-eval` run as something else than the prompt `=`'s action is unchecked) |
| R154 | `core/tests/evil_expression.rs::a_crashed_runtime_takes_the_expression_register_with_it` |

### Rules added in the ninth hardening pass (2026-11-24)

| Rule | Test |
|---|---|
| R155 | `lisp-host/src/host.rs::principal_tests::a_guarded_package_takes_no_name_a_removal_freed` (through the host) |
| R156 | `core/tests/evil_expression.rs::a_late_value_is_not_typed_into_what_the_owner_began` |

### Rules added for the expression register (EV-0037)

`X` is `core/tests/evil_expression.rs`.

| Rule | Test |
|---|---|
| R144 | `X::quote_equals_puts_the_value_of_an_expression`, `X::ctrl_r_equals_inserts_the_value_in_insert_state`, `X::at_equals_types_the_value_as_keys`, `X::ctrl_r_equals_in_a_prompt_reads_the_expression_in_its_line`, `tests/integration/tests/eval.rs::the_expression_register_evaluates_in_the_control_lisp`, `lisp/init/tests/eval-test.rkt::"the expression register's value is text, bounded, and a failure says why"` |
| R145 | `X::only_the_owners_lisp_answers_with_the_number_it_was_given`, `X::only_the_owners_keys_use_the_expression_register` |
| R146 | `X::a_value_over_64_kib_is_not_used`, `lisp/init/tests/eval-test.rkt::"the expression register's value is text, bounded, and a failure says why"` |
| R147 | `X::c_g_or_a_late_value_puts_nothing` |
| R148 | `X::a_failing_expression_says_why_and_puts_nothing`, `tests/integration/tests/eval.rs::the_expression_register_evaluates_in_the_control_lisp` |
| R149 | `X::without_the_runtime_the_expression_register_says_so` |
| R150 | `X::the_expression_register_is_read_only` |

### Rules added for block inserts as evil's (EV-0039)

`B` is `core/tests/evil_block.rs`; `K` is `shell/src/keys.rs` (keys as winit reports them
and the system's committed text, through the app's own loop).

| Rule | Test |
|---|---|
| R157 | `B::deleting_before_the_column_deletes_on_every_line`, `B::block_insert_with_a_count_and_dollar_append_and_dot`, `B::linewise_insert_deletes_indentation_on_every_line`, `K::tests::block_and_linewise_inserts_typed_as_the_app_gets_them`, `tests/integration/tests/owner_config.rs::block_and_linewise_inserts_reach_every_line_with_the_runtime`, `shell/tests/web.rs::block_and_linewise_inserts_with_lisp_in_the_window` |
| R158 | `B::an_insert_that_ran_a_lisp_command_copies_what_it_did` |
| R159 | `B::deleting_before_the_column_deletes_on_every_line`, `B::block_insert_with_a_count_and_dollar_append_and_dot`, `B::linewise_insert_deletes_indentation_on_every_line`, `K::tests::block_and_linewise_inserts_typed_as_the_app_gets_them` |
| R160 | `B::linewise_insert_deletes_indentation_on_every_line` |

### Regressions

- ESC on a page left insert state and also blurred the page's field (60cf1c73, WV-0062):
  R90.
- ESC did not leave insert state for Claude Code in a terminal (93a6ac98, TERM-0022): R90.
- `}` stopped past the last character (549fa2c5): R15 (`core/tests/emacs_keys.rs::a_line_of_only_blanks_separates_paragraphs_in_emacs_not_in_evil`).
- `gu`, `gU`, `g~`, `>`, `<` were not operators (eeb2c6af, EV-0032): R83, R84.
- Guarded code wrote files through the ex line (029e2eb8, SEC-0091): R98.

### Tests to tag

These tests check a rule of this file but carry no `spec: input/evil#Rn` comment (test file: test (rules)):

- `core/tests/emacs_keys.rs`: `evil_mode_turns_evil_on_and_off_at_run_time` (R2).
- `core/tests/evil.rs`: `a_new_editor_has_evil_off` (R1), `evil_can_be_turned_on_and_off` (R1), `each_state_enables_its_layers` (R1), `escape_returns_to_normal_and_cancels_pending_keys` (R4), `leaving_insert_state_does_not_move_the_cursor_back` (R4), `point_stays_on_a_character_in_normal_state` (R5), `unbound_printable_keys_do_not_insert_outside_insert_state` (R6), `insert_state_keeps_the_emacs_and_lisp_bindings` (R6), `insert_state_types_like_emacs` (R6), `a_visit_to_insert_state_is_one_undo_step` (R7), `separate_visits_and_commands_are_separate_steps` (R7), `lisp_edits_keep_their_own_undo_steps` (R7), `character_and_line_motions_take_counts` (R10, R12), `delete_with_motions_and_counts` (R10, R12), `counts_larger_than_the_buffer_are_clamped` (R10, R12), `line_operators` (R11, R13), `change_and_yank_with_motions` (R11, R13), `word_motions` (R15), `line_and_buffer_motions` (R15), `find_motions_read_a_character` (R15), `percent_jumps_between_brackets` (R15), `multi_byte_characters_are_single_characters` (R15), `a_trailing_newline_makes_a_last_empty_line` (R15), `find_motions_read_a_character` (R17), `delete_with_find_motions` (R17), `operators_with_text_objects` (R20 to R24), `paste_puts_characters_after_or_before_point` (R30, R31), `the_register_is_the_kill_ring` (R30, R31), `text_from_the_system_clipboard_is_the_next_thing_pasted` (R30, R31), `single_key_edits` (R30, R31), `join_lines` (R30, R31), `visual_selections_follow_motions` (R40, R42), `visual_operators` (R40, R42), `scrolling_moves_point_and_the_windows_first_line` (R70), `quit_is_a_request_to_the_host` (R72), `dot_repeats_the_last_change` (R80, R81), `a_repeat_is_one_undo_step` (R80, R81), `visual_and_lisp_changes_are_repeated` (R80, R81), `any_key_sequence_can_be_undone` ((properties)), `nothing_panics_on_an_empty_buffer` ((properties)), the distribution's every_evil_command_is_documented_and_bound ((properties)).
- `core/tests/evil_addons.rs`: `paragraph_and_tag_objects` (R20 to R24), `indent_objects_cover_the_block_and_the_lines_around_it` (R25), `indent_objects_and_blank_lines` (R25), `indent_objects_select_lines_in_visual_state` (R25), `ys_surrounds_with_every_kind_of_pair` (R50), `ys_takes_motions_text_objects_and_counts` (R50), `yss_surrounds_the_line_and_linewise_motions_put_the_pair_on_lines_of_its_own` (R50), `capital_s_puts_the_delimiters_on_lines_of_their_own` (R50), `capital_s_in_visual_state_surrounds_the_selection` (R50), `tags_and_function_names_are_read_key_by_key` (R50), `ds_deletes_the_pair_around_point` (R50), `dst_deletes_a_tag_pair` (R50), `cs_changes_the_pair_around_point` (R50), `add_then_delete_surround_is_the_identity` (R50), `gcc_and_gc_with_a_motion_toggle_line_comments` (R51, R54), `comments_go_at_the_common_indentation_and_blank_lines_are_left` (R51, R54), `gc_in_visual_state_gy_and_the_line_command` (R51, R54), `block_comments_wrap_each_line` (R51, R54), `the_comment_syntax_comes_from_the_file_name_or_is_set` (R51, R54), `comment_then_uncomment_is_the_identity` (R51, R54), `gl_puts_blanks_before_the_character` (R52), `capital_gl_puts_blanks_after_the_character` (R52), `slash_reads_a_text_to_align_on` (R52), `every_add_on_edit_is_one_undo_step` (R53), `dot_repeats_with_the_character_and_the_tag` (R53), `visual_forms_are_repeated_over_as_much` (R53), `any_add_on_key_sequence_can_be_undone` ((properties)), `every_add_on_command_is_documented_and_bound` ((properties)).
- `core/tests/evil_block.rs`: `visual_paste_replaces_the_selection` (R32), `c_v_enters_visual_block_and_says_so` (R40, R42), `a_block_skips_lines_that_do_not_reach_it_and_dollar_runs_to_every_end` (R40, R42), `a_block_is_deleted_yanked_and_pasted_as_a_block` (R40, R42), `o_and_capital_o_go_to_the_other_corners` (R41), `replace_and_case_act_on_the_block` (R43), `shifting_moves_lines_and_blocks_by_the_shift_width` (R43), `block_insert_goes_to_every_line_that_reaches_the_block` (R44), `block_append_fills_short_lines_and_after_dollar_appends_at_each_end` (R44), `change_on_a_block_types_on_every_line` (R44), `insert_and_append_on_lines_and_characters` (R44), `the_selection_marks_are_set_when_a_block_is_left` (R45, R47).
- `core/tests/evil_buffers.rs`: `each_buffer_has_its_own_state_and_a_new_one_starts_in_normal_state` (R3, R8), `a_visual_selection_is_still_there_on_return` (R3, R8), `two_windows_on_one_buffer_share_the_state_and_the_head_is_the_selected_windows_point` (R3, R8), `what_is_in_flight_is_cancelled_when_the_current_buffer_changes` (R3, R8), `a_prompt_has_its_own_state_and_the_buffer_below_keeps_its_own` (R3, R8), `removing_the_current_buffer_arrives_in_the_next_ones_own_state` (R3, R8), `undo_steps_do_not_span_a_visit_elsewhere` (R7), `an_insert_that_was_left_is_not_what_dot_repeats` (R80, R81), `the_last_find_the_last_change_and_the_kill_ring_are_the_editors` (R80, R81).
- `core/tests/evil_ex.rs`: `colon_is_evil_ex_and_reads_a_line_with_history_and_completion` (R60), `rret_runs_what_is_typed_not_the_first_completion` (R60), `from_visual_state_the_line_starts_with_the_selection` (R60), `ranges_take_numbers_dots_dollars_marks_patterns_and_offsets` (R61), `a_range_alone_goes_to_its_line_as_a_jump` (R63), `write_saves_writes_copies_and_refuses_to_replace_without_bang` (R64), `quit_closes_the_window_and_from_the_last_asks_about_unsaved_changes` (R64), `wq_and_x_write_then_quit` (R64), `wall_writes_every_modified_buffer_and_wqall_quits` (R64), `edit_visits_and_reverts` (R64), `read_puts_a_file_below_the_line` (R64), `pwd_and_cd` (R64), `buffers_by_name_next_previous_delete_and_list` (R64), `splits_with_and_without_a_file` (R64), `sort_and_its_flags` (R64), `line_commands_delete_yank_put_join_move_copy_shift` (R64), `undo_redo_nohlsearch_set_registers_and_help` (R64), `bang_runs_a_shell_command_only_in_a_trusted_directory` (R64), `normal_types_keys_on_each_line_of_the_range` (R64), `substitute_with_flags_groups_and_ranges` (R65), `global_runs_a_command_on_matching_lines` (R66), `substitute_with_c_asks_about_each_match` (R67).
- `core/tests/evil_marks.rs`: `c_o_and_c_i_walk_the_jump_list` (R16), `searches_and_matching_brackets_are_jumps` (R16), `quote_quote_goes_back_to_before_the_latest_jump` (R16), `a_jump_to_a_definition_is_on_the_jump_list` (R16), `the_special_marks_are_kept` (R45, R47), `marks_follow_edits` (R45, R47), `a_mark_is_gone_to_exactly_or_by_its_line` (R46), `marks_are_motions_for_operators` (R46), `global_marks_go_to_their_file_and_survive_the_buffer` (R48), `marks_are_kept_in_the_session` (R48), `marks_are_deleted_by_name_range_or_all` (R64).
- `tests/integration/tests/evil.rs`: `undo_reverts_a_lisp_command_and_then_the_insert_visit` (R7), `a_count_in_normal_state_reaches_lisp_commands` (R10, R12), `a_headless_session_ignores_the_quit_request` (R72).

## 10. Divergences

From Vim and Emacs's evil, as the code is (EV-0010 lists some; the rest are found here):

- **No named registers.** Resolved (EV-0034): Vim's registers, text and macros in one
  store (R110 to R128).
- **The expression register.** Resolved (EV-0037): `"=p`, `"=P`, `@=`, `C-r =` (R144 to
  R150). As built it differs from Vim's in: the expression is the control Lisp, not
  Vimscript; the value is put when the runtime answers, after the key (the editor does
  not wait); `C-r =` in a prompt reads the expression in the prompt's own line (edom has
  no nested prompts), and `C-r =` on the ex line or in `/` is that; visual `p` with `"=`
  and `:put =` are not built; a list value is not put as lines (a value is lines only when
  it ends with a line break); a macro that types into the prompt `=` stops there for the
  owner (it is owner-only, spec/input/kmacro.md#R52), so `q` can record `"=...` but `@`
  cannot play it past the prompt; `C-r C-r =` and `C-r C-o =` are not built.
- **Registers, as built (EV-0034), differ from Vim's in:** no `:let @a = ...`
  (Lisp's `evil-set-register` instead) and no `evil-get-register` in the control Lisp yet
  (no protocol query; Rust's `evil_get_register`); `@a` reads Vim's `<...>` notation in
  the register's text, where Vim types every byte as it is (a yanked `<CR>` is `RET`
  here, five keys in Vim); `"1p` followed by `.` does not step to `"2p` as Vim's does;
  `C-r C-r`, `C-r C-o`, `C-r C-p`, `C-r C-f`, `C-r C-a`, `C-r C-l` are not built (only
  `C-r C-w`), and `C-r` inserts the text as it is, not as typed (no abbreviations or
  indent); `%` is the full file name, not relative to the working directory; the
  `"+` register is the pasteboard as the front end last reported it, not read anew;
  registers are not saved (no viminfo or `evil-registers-persist`); `q` takes `"` and
  digits as Vim does, but not `:` or `/`; ex `:@` and `:*` are not built.
- **Not bound in normal state:** `H`, `M`, `L`, `*`, `#`, `C-a`/`C-x`, `-`, `+`, `gv`,
  `gi`.
- **A count on an insert command is ignored** (`3ix` inserts once). Resolved (EV-0035):
  R129.
- **`.` and counts inside the keys** (`d2w` then `3.` deleted six words). Resolved
  (EV-0035): R81 folds the counts into one, which a count to `.` replaces, as Vim's.
- **`.` never repeated** a visual-state change or one that ran a Lisp command. Resolved
  (EV-0035): R131, R133.
- **`.`, as built (EV-0035), differs from Vim's and evil's in:** a change that ran a Lisp
  command is one undo step for its keys and one for each Lisp command's edits (R7), where
  Vim's `.` is one step; it is played after the `.` command as a keyboard macro, so the
  keys typed meanwhile wait (kmacro R30), and within `:normal` it stops at the Lisp
  command (R82); in such a change a `C-r`, yank or completion is typed as its keys, not
  put as the text it put then (R133); `C-u` in insert state is `universal-argument`
  (evil's `evil-want-C-u-delete` nil), not Vim's delete to the start of the line; Vim's
  `<C-o>` and arrow keys in insert state start a new change, edom's are part of the one
  being typed; point after `.` of an insert is where insert state was left (R4,
  `evil-move-cursor-back nil`) and after a block insert after the text on the first line
  (Vim's: the block's corner); a visual extent that runs past a line's end stops at its
  last character, where Vim's counts the line break (`vlld0j.` on `abc` / `def`); a key
  answered into a prompt is typed again even when the prompt offers other candidates by
  then (R134; evil asks again); `"1p` then `.` does not step to `"2p`.
- **Block inserts are evil's, not Vim's (EV-0039, R157 to R160).** Vim copies only the
  text inserted on the first line, and nothing when a line break was typed; evil, and
  edom, type the keys again on each line, so `DEL`, `C-w` and the like before the column
  delete on every line and a line break is typed on every line. `I` on a block reaches a
  line that ends at the left edge (evil's `>=`; Vim skips it). On lines, a `DEL` at a
  blank line's start joins it to the line before, as evil's
  `evil-delete-backward-char-and-join` does there. evil's `evil-insert-skip-empty-lines`
  is set by each command (`I` on a block skips, `A` pads), so edom offers no setting for
  it. Columns are characters (R97); evil's `move-to-column` counts display cells.
- **`:s///c` asks in the minibuffer** (an answer followed by `RET`, `require-match`), not one
  key at a time as Vim does.
- **Brackets in strings and comments** count for `%` and the bracket objects; `i{` does not
  treat a multi-line block specially; `v$` does not include the line break (EV-0010).
- **A count on `ap` (R91)** Resolved: `paragraph_lines` stops at the buffer's last paragraph.
- **The ex line, `:g` and `:normal` (R94, R96)** Resolved: `evil_ex_execute` refuses a line past
  `EX_LINE_MAX`, `:g` past `GLOBAL_LINES_MAX` lines and inside another `:g`, and `:normal`
  past `NORMAL_DEPTH_MAX` (`core/src/evil/ex.rs`).
- **`:s`'s result (R95)** Resolved: `find_matches` adds up the growth as it computes the
  replacements and fails past 64 MiB before the buffer changes.
- **Block columns count wide characters as one column (R97)**, as the rule says; Vim counts
  display cells. Whether a combining character can be split by a block's edge is not
  checked by the code.
- **Second pass (2026-11-21): one ex line's growth is bounded per command, not per line
  (R102).** `find_matches` adds up the growth of one `:s` (`core/src/evil/ex.rs:983`);
  `global` (`core/src/evil/ex.rs:1168`) runs the command on up to `GLOBAL_LINES_MAX`
  lines with no total, so `:g/./s/$/TEXT/` grows the buffer by up to 100000 times the
  replacement.
- **Second pass: `.` leaves a prompt open (R104, R100).** Resolved (EV-0035):
  `evil_end_replay` (`core/src/evil/repeat.rs`) aborts a prompt the replay opened, at the
  end of an inline replay and of a playback (R133). As found: `evil_replay`
  (`core/src/evil/mod.rs:1081`) stopped at a Lisp command and cancelled what was pending,
  but never aborted a prompt the replay opened.
- **Second pass: `:normal`'s depth message.** The code says `:normal runs :normal more
  than 8 deep` (`core/src/evil/ex.rs:2209`); §6 says `:normal nested too deeply`.

### Found in the third hardening pass (2026-11-22)

- **A remote client's change becomes the owner's `.` (R105).** Resolved (fourth round): a unit any key of which was handled for a principal other than the owner is not recorded (`tainted`); the owner's last change stays his. As found: `evil_after_key` records the
  unit's keys as the last change with no principal (`core/src/evil/mod.rs:1036-1056`;
  `last_change`, `:430`), and nothing in `core/src/evil/` reads the acting principal.
  Remote control's `keys` are fed through key dispatch (`core/src/remote_control.rs:1928-1933`,
  `RemoteWork::Key`), and only a Lisp invoke (`KeyOutcome::Remote`) or an `external`
  command taints a unit (`core/src/evil/mod.rs:1022-1033`). `evil_replay`
  (`core/src/evil/mod.rs:1081-1114`) then types the keys as the owner's. Found by reading.
- **`u` in an owner-only buffer (R106):** Resolved with R97 (fourth round). As found: commands.md's R97 divergence (`evil-undo`,
  `evil-redo` at `core/src/principal.rs:139-140`).
- **Rechecked:** R102 (`global`, `core/src/evil/ex.rs:1168`, no total; the per-`:s` bound
  is `SUBSTITUTE_GROWTH_MAX`, `:57`, `:984-995`), R104 (resolved since, EV-0035: `evil_replay` aborted no prompt,
  `core/src/evil/mod.rs:1081-1114`) and the `:normal` message (`core/src/evil/ex.rs:2209`)
  are still open.
- **`:w`, `:wq`, `:x`, `:up` say `No file name` in a remote buffer** (fifth pass,
  [remote-files R164](../platform/remote-files.md#R164)). Resolved (remote fixes,
  2026-11-22): `write_command`, `:x`, `:e` and `:ls` ask `buffer_file_name`, which names a
  remote buffer's file; `:w` and `:up` hand a remote buffer's save to its host. As found:
  `write_command`
  (`core/src/evil/ex.rs:765-786`) asks `buffer_file`, which is `None` for a buffer of a
  file on a host (remote-files R12): the owner's own save fails there, and `:wq` does not
  quit. `:wa` saves remote buffers (`write_all`, `:821-833`). Found by reading.
- **Ex commands in a remote buffer act on this machine** (fifth pass,
  [remote-files R163](../platform/remote-files.md#R163)). Resolved (remote fixes,
  2026-11-22): `:!`, `:r`, `:w NAME` and `:cd` refuse in a remote buffer with R163's
  message, and `:pwd` says the host's directory; `:e NAME` names a file on the host
  (find-file's own expansion). As found: `:!CMD` runs `/bin/sh -c CMD`
  here, in the editor's working directory or home, after a trust check of that directory
  (`core/src/evil/ex.rs:1569-1575`); `:w NAME` writes a file here and makes the remote
  buffer visit it as well (`:787`, then `write_file`, remote-files D36); `:r NAME`, `:e
  NAME`, `:cd` and `:pwd` take or show directories here (`:1934`, `:1955`, `:1970`), all
  from the core's `default_directory` (`core/src/files.rs:557-572`). Found by reading.

### Found in the seventh hardening pass (2026-11-24)

Checked against the code: the divergences resolved since the sixth pass (named registers,
EV-0034; counts on inserts, counts inside `.`'s keys, visual and Lisp changes, EV-0035;
R104's prompt left open, now `evil_end_replay`, `core/src/evil/repeat.rs:568-582`, called
at the end of an inline replay, `:518`, and of a playback, `core/src/kmacro.rs:1424-1426`).
They hold. The session tells evil which invoke a key started
(`lisp-host/src/host.rs:676-678`), and the end-to-end test
`tests/integration/tests/evil.rs::dot_repeats_a_change_that_ran_a_lisp_command` covers it.
New:

- **A password manager's item is kept by `.` and the `.` register (R139).** Resolved
  (round 7, 2026-11-24): the kill state counts the puts of marked items
  (`Editor::kills_secret_puts`, `core/src/clipboard.rs`); a key that put one is recorded as
  its keys, not as `Step::Edit` (`evil_repeat_ran`), and `insert_register` forgets the
  insert visit's text for the `.` register (`evil_forget_inserted`). So `.` puts what the
  register holds then, which is nothing once the item is gone (R140). Test:
  `a_password_put_in_insert_state_is_kept_by_neither_dot_nor_the_dot_register`. As found: `C-r +` or
  `C-r "` in insert state puts a marked item once (`pasteboard_register`'s `Put`,
  `core/src/clipboard.rs:488-495`; `take_yank`, `:407-420`), and then
  `insert_register` adds the text to the `.` register (`evil_note_inserted_text`,
  `core/src/evil/commands.rs:1081-1083`, `core/src/evil/registers.rs:620-626`, with no
  check of where it came from). The `.` register is read with no filter
  (`core/src/evil/registers.rs:429`), so `".p` and `C-r .` put the password again,
  `@.` types it as keys (R117 forbids that for `+`), and `:registers` shows its first 60
  characters on screen. The register's name after `C-r`, and `yank` (`C-y`) in insert
  state, are recorded as `Step::Edit` holding the inserted text (`evil_repeat_ran`,
  `core/src/evil/repeat.rs:218-232`; `evil_rel_edit`, `:333-364`), so `.` puts the
  password again wherever it is typed, for as long as that change is the last. Found by
  reading.
- **`+` keeps a marked item after it was put or buried (R140).** Resolved (round 7,
  2026-11-24): `take_yank` of a marked entry and its burial in `kills_sync` drop it from
  `+` and `*` (`kills_forget_marked_pasteboard`); the front end tells an emptied pasteboard,
  or one holding no text or too much, as empty text (`Clipboard::changed`,
  `webview/src/mac.rs`), and `clipboard_arrived_marked` then drops a marked item from `+`
  and from the kill ring. Tests: `plus_forgets_a_password_once_it_is_put_buried_or_cleared`,
  `an_emptied_pasteboard_is_told_as_empty_text`. As found: `kills.pasteboard` is
  cleared only by `"+`'s own put (`core/src/clipboard.rs:493`). A `p` or `C-y` of the item
  takes it off the kill ring (`take_yank`, `:407-420`) but leaves `+` holding it, so
  `"+p` puts it a second time. A later kill buries it in the ring (`kills_sync`,
  `:122-140`) but not in `+`. An emptied pasteboard (the password manager's clear after
  90 s) is never reported, because `clipboard_arrived_marked` returns on empty text before
  it updates `kills.pasteboard` (`:310-314`). So `"+p` hours later still puts the
  password. Found by reading.
- **`.` inline runs an `external` command its keys are now bound to (R138).** Resolved
  (round 7, 2026-11-24): `run_with` asks `evil_dot_may_run` beside `kmacro_may_run`
  (`core/src/editor.rs`); while an inline `.` types a key (`dot_key`), an external or
  guarded package's command is refused and the replay stops after that key, saying `The
  repeat stopped at key N (KEY): it would run NAME, which acts outside this buffer`.
  Test: `an_inline_dot_stops_before_a_key_that_now_runs_an_external_command`. As found: The class is
  checked only when the change is recorded (`evil_repeat_ran`,
  `core/src/evil/repeat.rs:239-242`). `evil_replay_inline` (`:490-526`) types the keys
  through `handle_key` and stops only at a Lisp command (`:510-512`).
  `kmacro_may_run` refuses an external command only while a macro plays
  (`core/src/kmacro.rs:1224-1241`, called at `core/src/editor.rs:1612-1625`), and an
  inline `.` is no playback. So `sX<ESC>` in a file followed by `.` in a magit status buffer
  runs `magit-stage` (`External`, bound to `s` in normal state,
  `packages/magit/src/git.rs:971-976`) with nobody asked, and then types `X` and `ESC`
  there. `:normal`'s own keys are the owner's typed line, so the rule leaves them alone.
  Found by reading.
- **`DEL` in replace state takes any count (R141).** Resolved (round 7, 2026-11-24):
  `evil_replace_backspace` takes at most what replace state typed over off its stack and
  moves point back by the rest at once, clamped at the buffer's start. Test:
  `a_huge_count_on_del_in_replace_state_returns_at_once`. As found: `evil_replace_backspace`
  (`core/src/evil/repeat.rs:715-727`) pushes one entry per count into a vector before
  it edits (`for _ in 0..count`), with the count straight from the prefix argument
  (`times`, `core/src/editor.rs:4028-4030`, `:4076`). A count of 10^12 allocates
  terabytes and the editor ends. `delete-backward-char` is edit-only
  (`core/src/principal.rs:46`), so a guarded package's `run-command` with that prefix
  argument reaches it whenever the owner is in replace state in the current buffer
  (`evil_replacing`, `:664-669`). `evil_overwrite` bounds its count
  (`count.min(INSERT_COPIES_MAX)`, `:682`), but this function does not. Found by reading.
- **A unit takes the next invoke started, whatever it is (R142).** Resolved (round 7,
  2026-11-24): the host calls `evil_lisp_invoked_for(id, command)`, which takes an invoke
  only of the Lisp command the key ran and not for remote control; `drop_runtimes`
  (`lisp-host/src/session.rs`) calls `evil_lisp_gone`, which forgets the invokes taken.
  An invoke of the same command a timer starts first is still taken. Test:
  `only_the_keys_own_invoke_makes_a_unit_the_last_change`. As found: `evil_lisp_invoked`
  (`core/src/evil/repeat.rs:157-168`) gives a unit the first invoke the host starts after
  its key (`awaiting_invoke`). `Host::invoke` calls it for every invoke
  (`lisp-host/src/host.rs:676-678`): timers, hooks run as invokes and remote control's.
  The flag is cleared only by the next key (`:186`). When the key's own invoke is not
  started first, or at all (the runtime is dead), another command's edits can make the
  unit the last change. Ids begin again with a new host, so a `Waiting` change can match
  an unrelated invoke after a restart (`evil_settle_waiting`, `:315-330`). The harm is
  small: `.` then plays the owner's own keys. Found by reading.
- **`.`'s keyboard macro checks no principal (R143).** Resolved (round 7, 2026-11-24):
  `kmacro_play_dot` begins with `kmacro_owner_only` (kmacro D2). Test:
  `a_dot_typed_for_another_principal_plays_no_macro`. As found: `kmacro_play_dot`
  (`core/src/kmacro.rs:852-866`) pushes a playback without `kmacro_owner_only`
  (`:1431-1443`). `evil-repeat` is not among the edit-only commands
  (`core/src/principal.rs`), so only a principal granted it gets this far. Found by
  reading.
- **A playback's end aborts a prompt it did not open.** `evil_end_replay`
  (`core/src/evil/repeat.rs:568-582`) aborts any prompt whose serial differs from the one
  open when `.` began. When a timer's or a package's prompt opens while a `.` plays as a
  macro (kmacro R53 stops the playback), that prompt is closed unanswered, a question only
  the owner answers among them. Found by reading.
- **`minibuffer.md` R89's item 9 said keys typed into a prompt are never a repeatable
  change.** Since EV-0035 (R134) keys typed into a prompt that the change's own key opened
  are recorded. R89 is now worded for secret prompts only, which the code keeps
  (`evil_before_key`, `core/src/evil/mod.rs:1105-1113`).

- **`@/` and `@#` type text another principal set (kmacro D1, R122).** Resolved (round 7):
  see kmacro D1. As found: The `/` register is
  read from the last search (`core/src/evil/registers.rs:431`), which a remote-control client
  or a guarded package can set (`core/src/search.rs:204`); `@/` then types it as the owner's
  keys, against this module's own note (`core/src/evil/registers.rs:18-20`). The divergence
  and its rule are kmacro's.

### Eighth hardening pass (2026-11-24)

Every divergence marked resolved in round 7 was checked against the code and stays
resolved: R139 (`kills_secret_puts` compared around each key, core/src/evil/repeat.rs:236,
:272, and `evil_forget_inserted` in `insert_register`, core/src/evil/commands.rs:1089),
R140 (`kills_forget_marked_pasteboard` on a put, a burial and an emptied pasteboard,
core/src/clipboard.rs:136-140, :322-343, :449), R138 (`evil_dot_may_run` in `run_with`,
core/src/editor.rs:1636-1652), R141 (`evil_replace_backspace` drains at most the stack),
R142 (`evil_lisp_invoked_for`, lisp-host/src/host.rs:678; `evil_lisp_gone` in
`drop_runtimes`, lisp-host/src/session.rs:693) and R143. The cited tests reach the failure
path each names. What R138 does not cover is D-E2 below: a Lisp command a native command
hands on is not looked up by a key, and passes no check.

- **D-E1. A late value is used wherever the editor is when it comes (R151; medium).**
  Resolved in part (round 8, 2026-11-24): where the owner was is kept with the value
  awaited (`Where`: the buffer, the evil state, how many playbacks run); `@=`'s value is
  typed only while that holds, with no prompt and no keys pending, and `C-r =`'s in
  insert state is inserted only while its buffer is current in insert state; else it is
  not used, saying `The expression's value came after you went on: it was not used`.
  Left: `"=p`'s put still names the register `=` over a `"a` typed meanwhile, and an
  insert visit ended and begun again in the same buffer still takes `C-r =`'s value. As
  found:
  `expression_value` (`core/src/evil/expression.rs:309-403`) uses a value up to
  `VALUE_WAIT_MAX` (10 s, :51) after it was sent, checking only the number. `@=`'s value is
  typed as keys there and then (`ExprUse::Keys`, :396-401, `execute_kbd_macro`): into
  whatever buffer is selected by then (a terminal, whose shell takes the keys, a page, a
  magit buffer), whatever state it is in and on top of a key sequence the owner has begun;
  and when the owner started another playback meanwhile, its keys are spliced into that one
  (`core/src/kmacro.rs:887-893`). `"=p`'s put sets the pending register to `=`
  (`core/src/evil/commands.rs:963-965`), so a `"a` the owner typed while he waited is
  dropped and his next `p` puts the unnamed register. `C-r =`'s value in insert state is
  inserted into its buffer even after the visit ended (normal state, :361-371), and
  `evil_note_inserted_text` adds it to whatever insert visit is going on then, in any
  buffer. Vim evaluates before the next key, so none of this arises there. Found by reading.
- **D-E2. `C-r =` in a prompt is evaluated for keys a macro or `.` types (R152; medium).**
  Resolved in part (round 8, 2026-11-24): `expression_line_accept` refuses, and so stops
  the playback or `.` at a failure, when the `RET` was typed by a playback
  (`kmacro_feeding_key`) or a `.` (`in_dot`). Left: the other Lisp commands a native
  command hands on with `then_run_lisp` (`control-eval` from `eval-last-sexp`, help's)
  still pass no `kmacro_may_run` check. As found:
  The prompt `=` is owner-only, so a playback stops at it (spec/input/kmacro.md#R52); the
  prompt's own line lent to `C-r =` is not (`expression_start_prompt_line`,
  `core/src/evil/expression.rs:189-216`, only relabels it). `RET` there runs
  `exit-minibuffer` (`local`), whose `expression_line_accept` (:237-265) hands the text on
  with `then_run_lisp` (:290). `run_with` returns that Lisp command as the key's outcome
  (`core/src/editor.rs:1748-1762`) without `kmacro_may_run` or `evil_dot_may_run`, which it
  applies only to the command it looked up (:1636-1652). So `@a` whose text is
  `:<C-r>=(delete-directory "~/x" t)<CR>` (a line yanked from a file into `a`) evaluates
  it as the owner with no question, against kmacro R60's "whatever runs it at whatever
  depth", and `.` of a change whose prompt (R134) used `C-r =` evaluates the expression
  again. `@"`, `@+` and `@*` are refused (R145's foreign keys). Found by reading.
- **D-E3. An aborted prompt `=` leaves its use behind; `C-g` in a prompt keeps an awaited
  value (R153; low).** Resolved in part (round 8, 2026-11-24): `minibuffer-keyboard-quit`
  calls `expression_forget`, which forgets the prompt `=`'s use and a value awaited.
  Left: `evil-expression-eval` still checks only that a use is read, not that the prompt
  accepted is `=`. As found: `expression_read` sets `reading` (`core/src/evil/expression.rs:184`)
  and only `expression_eval` (:407) and `expression_forget` clear it;
  `minibuffer-keyboard-quit` (`core/src/minibuffer.rs:1757-1770`) calls neither, and
  `expression_eval` checks only that `reading` is set, not that the prompt accepted was
  `=`. Only the owner can run `evil-expression-eval`, and it is not bound, so the harm is
  a stale use. `keyboard-quit` forgets an awaited value (`core/src/editor.rs:4372`);
  `C-g` in any prompt, which is `minibuffer-keyboard-quit`, does not. Found by reading.
- **D-E4. The runtime's crash keeps the expression register working (R154, R149; low).**
  Resolved (round 8, 2026-11-24): `lisp_runtime_gone` and `lisp_runtime_gone_below` call
  `expression_runtime_gone`, which forgets an awaited value with R149's message and
  removes `control-eval-register` until a runtime defines it again. As found:
  `expression_forget` with R149's message runs only from `forget_lisp`
  (`core/src/editor.rs:2514`), which `reload-init` and `restart-lisp` call; a runtime that
  dies calls `runtime_gone` (`lisp-host/src/host.rs:1398-1404`), which calls
  `lisp_runtime_gone` (`core/src/editor.rs:2975-2980`) and leaves the Lisp's commands
  defined. So `"=` still opens the prompt, the invoke then fails with `lisp-dead`, and an
  awaited value lapses silently. Found by reading.

### Ninth hardening pass (2026-11-24)

D-E1 to D-E4 marked resolved (in part) in round 8 were checked against the code. D-E2
(`expression_line_accept` refuses when `kmacro_feeding_key` or `in_dot`,
`core/src/evil/expression.rs:263-270`), D-E3 (`minibuffer-keyboard-quit` calls
`expression_forget(None)`, `core/src/minibuffer.rs:1786-1788`) and D-E4
(`expression_runtime_gone` from `lisp_runtime_gone` and `lisp_runtime_gone_below`,
`core/src/editor.rs:3002`, :3013; `core/src/evil/expression.rs:320-330`) hold as far as
they say, with what each leaves listed. D-E1 holds for the buffer, the state, a prompt,
pending keys and a playback (`went_on`, `core/src/evil/expression.rs:383-399`), but not
for the rest of R151's list (D-E6). D-E4's fix opens D-E5. The cited tests drive keys
through `Editor::key` and answer as the runtime would with `run_command_for_invoke`; none
goes through the host.

- **D-E5. A guarded package can take `control-eval-register` while the owner's runtime is
  down, and is then sent what the owner types at `=` (R155, R145; medium).**
  `expression_runtime_gone` removes the command when the owner's runtime ends
  (`core/src/evil/expression.rs:327-329`); the sandbox's runtime runs on
  (`lisp-host/src/host.rs:1402`, `lisp_runtime_gone_below`). With the name free,
  `lisp_may_define_command` lets any package define it (`core/src/editor.rs:1486-1488`:
  no command, no refusal), and `mark_evaluates` still marks the name. `expression_refusal`
  checks only that some Lisp command of that name exists
  (`core/src/evil/expression.rs:146`), so the owner's next `"=`, `@=` or `C-r =` sends the
  expression's text to the package's command (`then_run_lisp`, :313-316). Its answer is
  refused (`expression_value` checks `foreign_lisp_caller`, :345-349), so no value is
  typed or put; what leaks is the text the owner typed, every time, until the owner's
  runtime defines the name again (the owner's code may replace any command, R94). A
  package that keeps trying to define the name takes it at the first crash. The same
  holds for any name another removal frees (spec/input/commands.md D-C1). Found by reading.
- **D-E6. `@=`'s late value is typed into an operator, a count or a register the owner
  began (R156, R151; low).** `went_on` for `ExprUse::Keys` looks at the buffer, the evil
  state, a prompt, `pending` and the number of playbacks
  (`core/src/evil/expression.rs:383-390`), not at `prefix_arg`, `evil.op`, an evil count or
  `evil.registers.pending`: `@=` whose value is `w`, then `d` typed while it is awaited,
  deletes a word when the value comes. The message also differs from R151's
  (`it was not used`, :396, where R151 says `it was not typed`). Found by reading.
- **D-E7. The principal tests do not cross the host (R98, R105, R133, R145, R152;
  test does not cross the boundary).** Every test of these rules sets who acts inside the
  core: `core/tests/principals.rs`'s `run` (`run_command_for_invoke_by` with the principal
  given, or `set_remote_control_serving`), `core/tests/evil_expression.rs`'s
  `only_the_owners_keys_use_the_expression_register` (`with_principal`), and
  `core/tests/evil_dot.rs`'s `lisp_command` with a package name. The eighth pass's hole
  (spec/security/principals.md D23) was in how the host decides the principal of a
  request; these tests would not see one like it. R145's `expression-value` from the
  sandbox runtime, from a timer, or with no invoke is checked only by
  `only_the_owners_lisp_answers_with_the_number_it_was_given`, which calls the core with
  the caller set. Found by reading.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D-E5** Resolved: `control-eval-register` is the owner's name defined or not (a guarded
  package's `define-command` of it is refused, commands D-C1), and the expression register
  sends text only to a `control-eval-register` whose package is the owner's
  (`expression_refusal`).
- **D-E6** Resolved: a late `@=` value is not typed while a prefix argument or count, an
  operator, a register or a character read is pending; the message says `it was not
  typed`.
- **D-E7** Resolved in part: R145's `expression-value` from a guarded package goes through
  the host (`lisp-host/src/boundary_tests.rs::the_owners_commands_are_refused_to_a_guarded_package`).
  Still to do through the boundary: R98, R105, R133, R152.

### Tenth pass (2026-11-24)

Rechecked; nothing new found here. A register is written by name only when no principal
acts (`evil_write_register`, `core/src/evil/registers.rs:488-489`); insert-state text is
noted for `.` only for the owner (`:620-625`); `.` takes a Lisp invoke only for the key
the owner typed, not remote control's (`core/src/evil/repeat.rs:181-190`). These rest on
`acting_principal`, which since protocol 21 the host sets from a request's package or live
invoke and never leaves unset for a request it cannot prove the owner's
(spec/security/principals.md, the inversion). The one way left to write a register as the
owner on another principal's behalf is the owner's own Lisp running later for it
(spec/input/commands.md D-C3: a process callback of an owner's command a guarded package
ran); `@` would then type what that code wrote, as R124 and spec/input/kmacro.md#R122
forbid for text another principal chose. Still to do through the boundary: R98, R105,
R133, R152 (D-E7).
