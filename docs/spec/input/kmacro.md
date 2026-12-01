# Keyboard macros

## 1. Scope

This part is edom's keyboard macros (decision 0173): recording the keys the owner types
and typing them again, as Emacs's kmacro does, and evil's `q` and `@`, which use the same
recorder and player. It owns: what is recorded and what is not; where the recording goes
(the last macro, evil's registers); how a playback types its keys, in which order, for how
long, and when it stops; the question a playback asks before an `external` command; the
bounds on macros and playbacks; who may record and play.

It does not cover: how a typed key is looked up and run (spec/input/keymaps.md,
spec/input/commands.md), evil's states and `:normal` itself (spec/input/evil.md), the
minibuffer's prompts (spec/input/minibuffer.md), principals in general
(spec/security/principals.md).

## 2. Terms

- **Key at the top**: a key handed to `Editor::handle_key` from outside it (the front end,
  the session, a test), not by a command typing keys (`.`, `:normal`, a playback). Keys a
  playback types and the owner's keys it held (R30) are typed by the player.
- **Owner's key**: a key at the top while no principal other than the owner acts
  (spec/security/principals.md); remote control's `keys` and a guarded package's keys are
  not.
- **Idle**: no key sequence pending, no prefix argument, no describe-key reading, no evil
  operator, count or character read, no keymap being waited for.
- **Macro**: a sequence of key chords, at most `MACRO_KEYS_MAX` (100000) long.
- **Last macro**: Emacs's `last-kbd-macro`. **Register**: one of evil's registers
  (spec/input/evil.md R110), which hold text and macros alike: `q` records into `a` to
  `z`, `0` to `9` or `"` (`A` to `Z` name `a` to `z` for appending), the keys written as
  text in Vim's notation; `@` plays any register's text as keys (spec/input/evil.md#R121).
- **Playback**: one run of a macro, a count of **rounds**. **Scheduled**: started by a key
  at the top or a command not run by a playback's key; it runs after that key, in
  **slices**. **Inline**: started by keys a command types there and then (`:normal`,
  `.`); it runs to its end inside that command. A macro called by a playback's own key is
  **spliced** into that playback.
- **Step**: one key a playback types, counted from 1 over the whole playback.
- **Stable point**: the place in a playback before a key at which the editor was idle with
  no prompt open: the buffer, point, the length of the transaction log, and the keys typed
  since.

## 3. Interface

### Commands and keys

| Command | Effect | Keys |
|---|---|---|
| `evil-record-macro` | `local` | `q` in `evil-normal` |
| `evil-execute-macro` | `reversible` | `@` in `evil-normal` |
| `kmacro-start-macro` | `local` | `C-x (`, `C-x C-k s` |
| `kmacro-start-macro-or-insert-counter` | `local` | `<f3>` |
| `kmacro-end-macro` | `local` | `C-x )` |
| `kmacro-end-or-call-macro` | `reversible` | `<f4>` |
| `kmacro-end-and-call-macro` | `reversible` | `C-x e` |
| `kmacro-end-or-call-macro-repeat` | `reversible` | `C-x C-k C-k` |
| `kmacro-call-macro`, `call-last-kbd-macro` | `reversible` | none |
| `kmacro-call-ring-2nd-repeat` | `reversible` | `C-x C-k C-l` |
| `kmacro-cycle-ring-next`, `kmacro-cycle-ring-previous` | `local` | `C-x C-k C-n`, `C-x C-k C-p` |
| `kmacro-delete-ring-head`, `kmacro-swap-ring` | `local` | `C-x C-k C-d`, `C-x C-k C-t` |
| `kmacro-view-macro`, `kmacro-view-macro-repeat` | `local` | none, `C-x C-k C-v` |
| `kmacro-insert-counter` | `reversible` | `C-x C-k C-i`, `C-x C-k TAB` |
| `kmacro-set-counter`, `kmacro-add-counter`, `kmacro-set-format` | `local` | `C-x C-k C-c`, `C-x C-k C-a`, `C-x C-k C-f` |
| `kmacro-name-last-macro`, `name-last-kbd-macro` | `local` | `C-x C-k n`, none |
| `kmacro-bind-to-key` | `local` | `C-x C-k b` |
| `edit-kbd-macro` | `local` | `C-x C-k e` |
| `kmacro-edit-macro` | `local` | `C-x C-k RET`, `C-x C-k C-e` |
| `edmacro-finish-edit`, `edmacro-abort` | `local` | `C-c C-c`/`Z Z`, `C-c C-k`/`Z Q` in `edmacro-mode` |
| `apply-macro-to-region-lines` | `reversible` | `C-x C-k r` |
| `insert-kbd-macro` | `reversible` | none |
| `consult-kmacro` | `reversible` | none (the owner binds `C-c k`) |
| `start-kbd-macro`, `end-kbd-macro`, `define-kbd-macro` | `local` | none (Lisp's) |
| `execute-kbd-macro` | `reversible` | none (Lisp's) |

A macro named by `kmacro-name-last-macro`, `define-kbd-macro` or `kmacro-bind-to-key` is a
command of class `reversible`.

### Settings

| Name | Type | Default | Who sets it |
|---|---|---|---|
| `last-kbd-macro` | string (keys as `kbd` reads them) | `""` | as any setting; setting it makes those keys the last macro |
| `defining-kbd-macro` | boolean | `#f` | nobody: read only |
| `executing-kbd-macro` | boolean | `#f` | nobody: read only |

### Lisp

Control Lisp (`lisp/control/main.rkt`): `(kbd KEYS)`, `(start-kbd-macro [APPEND])`,
`(end-kbd-macro [REPEAT])`, `(execute-kbd-macro KEYS-OR-NAME [COUNT])`,
`(call-last-kbd-macro [COUNT])`, `(name-last-kbd-macro 'NAME)`,
`(insert-kbd-macro ['NAME])`, `(define-kbd-macro NAME "KEYS")`;
`(symbol-value 'last-kbd-macro)` and the other two settings. elisp-lite: `kbd` (a key
vector, as before), `execute-kbd-macro`, `start-kbd-macro`, `end-kbd-macro`,
`call-last-kbd-macro`.

`evil-record-macro` reads a register's name (a character read, as `m` reads a mark's)
unless a macro is being recorded, which it ends. `evil-execute-macro` reads a register's
name, or `@`, with a count.

### Mode line

The segment `kmacro` (right, order 1, priority 10) shows `Def` while a macro is recorded
for the last macro and `Def @x` while one is recorded into register `x`; nothing
otherwise.

### Rust (`edom_core::Editor`, `edom_core::kmacro`)

`defining_kbd_macro()`, `kmacro_recording_register()`, `executing_kbd_macro()`,
`last_kbd_macro()`, `set_last_kbd_macro(keys)`, `kmacro_register(name)`,
`kmacro_registers()`, `start_kbd_macro(target, append)`, `end_kbd_macro()`,
`execute_kbd_macro(keys, count, what)` (`kmacro_register(name)` reads the register's text
as keys, spec/input/evil.md#R121); for a session: `set_kmacro_driver(on)`,
`kmacro_next_key()`, `kmacro_after_key(fed)`, `kmacro_lisp_done(id, result)`,
`kmacro_due()`, `kmacro_settle()`; for headless callers and tests: `kmacro_finish()`,
`set_kmacro_slice_keys(n)`. In `edom_core::kmacro`: `MacroTarget`, `KmacroFed`,
`format_keys`, `parse_keys`, `format_counter`, and the bounds `MACRO_KEYS_MAX`,
`REPEAT_MAX`, `PLAY_KEYS_MAX`, `QUEUE_MAX`, `TYPEAHEAD_MAX`, `SLICE_KEYS`, `SLICE_TIME`,
`INLINE_DEPTH_MAX`, `RING_MAX`, and the error kinds `KMACRO_ERROR` (`kmacro-error`) and
`KMACRO_EXTERNAL` (`kmacro-external`).

The session (`edom_lisp_host::Session`) drives scheduled playbacks: `Session::key`,
`Session::run_command` and `Session::pump` call `Session::play_macro`, and
`Engine::next_deadline` is now while `kmacro_due()`.

## 4. Behaviour

### Recording

- **R1.** While a macro is recorded, every owner's key at the top MUST be appended to it
  before it runs, keys typed into prompts included, except as R3, R50 to R52 and R71 say.
  Keys a command types (`.`, `:normal`, a playback's) MUST NOT be recorded; the key that
  types them is.
- **R2.** The command that ends a recording MUST leave out the keys of its own key
  sequence: the keys from the last point at which the editor was idle with no prompt open
  (or with the prompt open that was open when the recording started), so `q` (and `C-x )`,
  `M-x end-kbd-macro RET`, a prefix argument before them) is not part of the macro.
- **R3.** A key typed with no prompt open whose key sequence is bound to nothing, or whose
  command fails, MUST be taken out of the recording with the rest of its key sequence, as
  Emacs keeps only the keys of commands that ran. Inside a prompt such keys stay.
- **R4.** `C-g` (`keyboard-quit`) with no prompt open while a macro is recorded MUST end
  the recording and drop it: the last macro and the register stay as they were, and the
  echo area says `Quit: the keyboard macro being defined was dropped` (Emacs's
  `kmacro-keyboard-quit`). `C-g` in a prompt is recorded as any key.
- **R5.** A macro MUST be written as text as Emacs's `format-kbd-macro` writes it: runs of
  plain characters other than space as one word, every other key by its name (`C-a`,
  `SPC`, `RET`, `<f3>`), words separated by one space; a run that would read back as
  other keys (`RET` typed as R, E, T) is written one key a word. `parse_keys` MUST read
  that text back into the same keys (Emacs's `kbd`): each blank-separated word is a key's
  name if it is one, else its characters typed one by one; a word that looks like a key
  with a modifier but is not one (`C-nonsense`) MUST fail with `kmacro-error`.
- **R6.** A recording for the last macro that ends with no keys MUST leave the last macro
  as it was and say `Ignore empty macro`. Otherwise the last macro before it MUST go to
  the front of the ring (at most `RING_MAX`, 8, older ones dropped), unless the recording
  appended to it.

### evil

- **R10.** `q` followed by a register's name MUST start recording into it: a lower-case
  letter, a digit or `"` replaces the register when the recording ends, an upper-case
  letter appends to its lower-case register (to the keys its text reads as). When it ends
  the register MUST hold the macro as text in Vim's key notation (spec/input/evil.md#R121),
  and
  a non-empty macro MUST also become the last macro (so `C-x e` plays it); the register
  becomes the one `@@` plays (R14). `q a q` MUST empty register `a` (Vim's idiom before a
  macro that calls itself).
- **R11.** `q` while any macro is recorded (by `q` or by Emacs's keys) MUST end the
  recording.
- **R12.** While a macro is recorded the mode line MUST show the segment `kmacro` (§3).
- **R13.** `q` or `@` followed by a character that names no register MUST fail with
  `kmacro-error` `Invalid register name: C` and record or play nothing.
- **R14.** `@` followed by a register's name MUST play the register's text as keys
  (spec/input/evil.md#R121; any register: `@0`, `@"`, `@+`, `@-`), a count times (once
  without one), and make it the register `@@` plays; `@:` runs the last ex line again
  (spec/input/evil.md#R122). `@@` MUST play that
  register again, or the last macro when no register was played or recorded yet;
  with neither it MUST fail with `kmacro-error` `No previously used register`. An empty
  or never-set register MUST play nothing and say `Register C is empty`, without failing
  (so a recording that calls its own empty register keeps that key).
- **R15.** `:normal @a` and `:[range]normal @a` MUST play the register on the line, or on
  each line of the range, as R22 says, together with the other keys of `:normal`.

### Playing

- **R20.** A playback MUST type its keys through `Editor::handle_key` in order, round
  after round, so each key does what it would do typed: keys answer the prompts and
  character reads the macro's earlier keys opened. A scheduled playback MUST start after
  the command that started it has run; with a session, Lisp commands its keys run go to
  the runtime as for typed keys, and a command that goes on in the background makes the
  playback wait until it finishes (and stop if it fails); with no session the core types
  the keys itself and a key bound to a Lisp command fails the step.
- **R21.** A macro started by a key a playback typed MUST be spliced: its keys, a count
  times, come before the keys still to come of that playback. A count of 0 there MUST
  fail with `kmacro-error`.
- **R22.** A macro started by keys a command types there and then (`.`, or `:normal` run
  inside another command, R126) MUST be played inline: to its end, inside that command, the core alone (a Lisp command fails the
  step, and an external one is not asked about, R62). Inline playbacks MUST nest at most
  `INLINE_DEPTH_MAX` (8) deep; one deeper MUST fail with `kmacro-error` `Keyboard macros
  nested too deeply`. `.` of a change that ran a Lisp command is itself played
  as a scheduled playback, `the repeat` in its messages (spec/input/evil.md#R133); inside
  a playing macro its keys are spliced as R21 says.
- **R23.** A macro that calls itself (`q a q`, then `q a ... @ a q`) MUST go on until a
  step stops it (R25, R26), a bound is reached (R42, R43), or R24 stops it.
- **R24.** A playback MUST stop when a round started with a count of 0 (until it fails), or
  a splice (R21), would begin with the editor where the previous one began: the same
  current buffer, point, transaction log length and open prompt. Its message ends with
  `it called a macro again without changing anything` for a splice; a count-0 playback
  ends with no message, as one that ran out of rounds.
- **R25.** A step whose key sequence is bound to nothing, or whose command (native or
  Lisp) fails, MUST stop the playback, the rounds and macros still to come included, and
  the echo area MUST say where: `WHAT stopped at key N (KEY), round R: WHY`, WHAT being
  `Macro @x` or `The keyboard macro`, N the step, KEY the key, `, round R` left out for a
  playback of one round, WHY the failure's message (`C-c Z is undefined`).
- **R26.** A step that rings the bell MUST stop the playback after it, as R25 says: an evil
  motion that cannot be made (`the motion cannot be made`: `j` on the last line, `k` on the
  first), and `forward-char`, `backward-char`, `next-line`, `previous-line` and `kill-line`
  at an end of the buffer (`End of buffer`, `Beginning of buffer`), as Emacs signals there.
  Outside a playback these commands do as before.
- **R27.** The edits of a scheduled playback in the buffer it started in MUST be one undo
  step (a Lisp command's edits keep their own step, as spec/input/evil.md R7 says of insert
  state). The edits of an inline playback join the step of the command that typed it.

### The owner's keys during a playback

- **R30.** While a scheduled playback has keys to type or waits for a Lisp command, an
  owner's key at the top other than `C-g` MUST NOT run: it is held, up to `TYPEAHEAD_MAX`
  (256) keys (later ones are dropped, saying so), and typed after the playback ends, in
  order, as keys at the top (recorded if a recording is on).
- **R31.** `C-g` then MUST stop every playback, drop the held keys, run as `C-g` does, and
  say `WHAT stopped at key N (KEY)...: stopped by C-g`.

### Bounds

- **R40.** A macro MUST hold at most `MACRO_KEYS_MAX` (100000) keys: a recording that
  reaches it MUST end there, keeping what it has, and say so; `set_last_kbd_macro`,
  `execute_kbd_macro` and `parse_keys` MUST fail with `kmacro-error` `A keyboard macro has
  at most 100000 keys` for a longer one.
- **R41.** A count MUST be from 0 to `REPEAT_MAX` (1000000); a negative or larger one MUST
  fail with `kmacro-error` and play nothing.
- **R42.** One playback MUST type at most `PLAY_KEYS_MAX` (10000000) keys, its splices
  included; at that step it MUST stop as R25 says.
- **R43.** The keys waiting to be typed in one playback MUST be at most `QUEUE_MAX`
  (1000000); a splice that would pass it MUST stop the playback as R25 says.
- **R44.** R30's held keys are at most `TYPEAHEAD_MAX`.
- **R45.** A scheduled playback driven by a session MUST type at most `SLICE_KEYS` (4096)
  keys or for at most `SLICE_TIME` (8 ms, the editor's monotonic clock, checked between
  keys) before returning to the event loop; it goes on at the next pump, which
  `Engine::next_deadline` makes due at once. So the editor's thread is never held longer
  than one slice and one key, and `C-g` is read between slices.

### Prompts and secrets

- **R50.** A key typed into a secret prompt (`Prompt::secret`) or into a buffer whose text
  is concealed MUST NOT be recorded: it MUST end the recording before it, keeping the
  keys before it (the key that opened the prompt among them), and say `Recording stopped:
  keys typed into a password prompt are never recorded; the macro ends before them`.
- **R51.** A key that a web page or a terminal's program takes (spec/input/keymaps.md:
  the page or the program has the keyboard) MUST end the recording the same way: edom
  cannot tell a page's or a program's password from other text.
- **R52.** A key typed into a question only the owner answers (`Prompt::owner_only`: trust,
  grants, a package's trust, remote control's questions) MUST NOT be recorded, and a
  playback MUST NOT type into one: when the next key would go to such a question, or to a
  secret prompt, the playback MUST stop, leaving it open for the owner, and say
  `...: it reached a question only you answer (PROMPT)` or `...: it reached a password
  prompt (PROMPT), which only you type into`.
- **R53.** A playback MUST NOT type into a prompt that opened other than as the effect of
  a key (a timer's, a hook's, a package's): it MUST stop as R52 says, `...: a prompt it did
  not open appeared (PROMPT)`.

### External commands

- **R60.** While a playback's key runs, or a Lisp command it waits for runs commands, a
  command of class `external` (native or Lisp, at any depth: `M-x`'s, the ex line's
  `:w`) MUST NOT run until the owner allowed it for that playback: it fails with
  `kmacro-external`, and the owner is asked, in an owner-only prompt with `y-or-n-p`'s
  keys, `This macro runs NAME, which acts outside this buffer. Run it? (y or n) `. `y`
  MUST let every external command of the rest of that playback run without asking again,
  except for keys that came from outside edom (R135);
  `n`, `C-g` or leaving the prompt any other way MUST stop the playback, saying `...: you
  did not let it run NAME`.
- **R61.** Before asking, the playback MUST go back to its last stable point: the keys
  typed since are put back to be typed again after the yes, point goes back, a pending key
  sequence, prefix argument, evil operator and a prompt opened since are dropped. When
  anything but a prompt's input was edited since the stable point (or anything else R128
  names changed), or there is none, it MUST NOT ask: it stops, saying `...: it runs NAME,
  which acts outside this buffer, after changing more than point since it was last idle,
  so it cannot ask first`.
- **R62.** A macro spliced into `:normal`'s playback (R126) is asked about as R60 says.
  An inline playback MUST NOT ask: an external step stops it (and the playbacks
  around it), saying `...: it runs NAME, which acts outside this buffer; a macro played
  inside :normal or . does not ask, so it stopped`.

### Principals

- **R70.** Only the owner MAY record or play a macro: every command of §3 (the list
  `MACRO_COMMANDS`) is owner-only (`crate::principal::owner_only_command`), so for any
  other principal, whatever it was granted and without asking the owner, it MUST fail
  with `effect-denied` (`PRINCIPAL may not run NAME: only the owner records and plays
  keyboard macros`; remote control's request is refused `not-allowed` with the same
  text); `start_kbd_macro`, `end_kbd_macro`, `execute_kbd_macro` and the commands of named
  macros MUST refuse the same way when called for another principal.
- **R71.** A key typed for another principal (remote control's `keys`, a guarded
  package's, keys read again after a package loaded) MUST NOT be recorded, and MUST NOT be
  held by R30.

### Emacs's keys

- **R80.** `kmacro-start-macro` (`C-x (`) MUST start recording for the last macro: with
  `C-u` alone (the raw prefix `(4)`, which edom tells from `4` for this command and
  `kmacro-insert-counter` only) it MUST append to the last macro and play it once first
  (Emacs's `kmacro-execute-before-append`); with a number N it MUST set the counter to N;
  otherwise the counter MUST become 0 and its format `%d`. It MUST fail with
  `kmacro-error` while a macro is recorded, and when a playing macro's key runs it.
  `<f3>` MUST do the same, except that while a macro is recorded or played it inserts the
  counter (R100).
- **R81.** `kmacro-end-macro` (`C-x )`) MUST end the recording (R2); with a count N other
  than 1 it MUST then play the new macro N - 1 more times (N 0 or less: until it stops,
  R24). Not recording, it MUST fail with `kmacro-error` `Not defining a keyboard macro`.
- **R82.** `kmacro-end-and-call-macro` (`C-x e`) MUST end a recording if there is one, then
  play the last macro a count times (1 without a count, 0 until it stops), saying
  `(Type e to repeat macro)`; with no last macro it MUST fail `No keyboard macro has been
  defined`. `<f4>` MUST end a recording, or else play the last macro a count times.
  `C-x C-k C-k` does as `<f4>`.
- **R83.** After `C-x e`, `C-x C-k C-k`, `C-x C-k C-l`, `C-x C-k C-n`, `C-x C-k C-p` and
  `C-x C-k C-v`, the last key of the binding alone (`e`, `C-k`, `C-l`, `C-n`, `C-p`,
  `C-v`), typed next with the editor idle and no prompt open, MUST run that command again
  (Emacs's `kmacro-call-repeat-key` and `kmacro-repeat-on-last-key`); any other key MUST
  end this and do what it does.

### The ring

- **R90.** `kmacro-cycle-ring-next` MUST make the ring's newest macro the last one and put
  the last one at the ring's end; `kmacro-cycle-ring-previous` MUST do the reverse;
  `kmacro-swap-ring` MUST swap the last macro and the ring's newest;
  `kmacro-delete-ring-head` MUST drop the last macro, the ring's newest taking its place;
  `kmacro-call-ring-2nd-repeat` MUST play the ring's newest. Each macro keeps its counter
  and format: the one made last brings its own. They say `Macro: KEYS` (with
  ` [COUNTER]` when the counter is not 0 or its format not `%d`); with nothing to turn to,
  `Only one keyboard macro is defined` or `No keyboard macro defined`.
- **R91.** `kmacro-view-macro` MUST say `Last macro: KEYS` (cut at 120 characters, `...`
  after); `C-x C-k C-v` the same, and each `C-v` right after the next older macro of the
  ring (`Macro N: KEYS`).
- **R93.** `apply-macro-to-region-lines` (`C-x C-k r`) MUST play the last macro once for
  each line the region touches, a line where the region ends at its very start excepted,
  each round starting at the start of its line as it is then (a mark follows the edits),
  as one scheduled playback (R20, R27); it MUST fail with `kmacro-error` while a macro
  plays, without a last macro, and without a mark.

### The counter

- **R100.** `kmacro-insert-counter` (`C-x C-k C-i`, `<f3>` while recording or playing)
  MUST insert the counter written in its format at point, then add the count (1) to the
  counter; with `C-u` alone it MUST insert the counter's value before its last addition
  and add nothing.
- **R101.** `kmacro-set-counter` MUST set the counter to the count, or to a number read;
  `kmacro-add-counter` MUST add the count, or a number read; `kmacro-set-format` MUST read
  the format (at most 200 characters; empty means `%d`). A format holds text and `%d`,
  `%x`, `%X`, `%o`, `%c` (the character of that code), `%%`, each with an optional `0` and
  width (`%03d`); a negative number zero-padded keeps its sign first (`-07`). Anything
  read that is not a number MUST fail with `kmacro-error` `Not a number: TEXT`.

### Naming, binding, editing, keeping

- **R110.** `kmacro-name-last-macro` (`C-x C-k n`) and `define-kbd-macro` MUST define a
  command of the name given (ASCII letters, digits and `-_+*/!?<>=.`, at most 100, not
  starting with `-`) that plays the macro, a count times; a name of a command that is not
  such a macro MUST fail with `kmacro-error` `NAME is a command already, not a keyboard
  macro`, and naming one again replaces it.
- **R111.** `kmacro-bind-to-key` (`C-x C-k b`) MUST read a key in edom's key syntax
  (`C-c m`), a digit or upper-case letter alone meaning `C-x C-k` and it, define the
  command `kmacro-key-KEY` as R110 does and bind the key to it in the global keymap, for
  the session. A key bound to a command that is not such a macro MUST be refused with
  `kmacro-error` `KEY runs COMMAND; unbind it first (keymap-unset)`.
- **R112.** `insert-kbd-macro` MUST insert at point, for a named macro, the two lines
  `(define-kbd-macro NAME` and `  "KEYS")`, and for an empty name the line
  `(setopt last-kbd-macro "KEYS")`, KEYS written as R5 says with `"` and the backslash
  escaped: control Lisp that defines the macro again when an init file loads it. A name
  that is no macro MUST fail.
- **R113.** `edit-kbd-macro` (`C-x C-k e`) MUST read which macro (empty: the last; `@a`:
  register a; a name), and `kmacro-edit-macro` (`C-x C-k RET`) take the last, and show it
  in a new buffer `*Edit Macro*` (layer `edmacro-mode`): two comment lines,
  `Command: WHICH`, `Macro:`, then the words of R5 one a line, point at the end.
  `C-c C-c` MUST read every line after `Macro:`, `;;` starting a comment, as R5's keys,
  store them where they came from and remove the buffer; keys that do not read MUST fail
  and keep the buffer. `C-c C-k` MUST remove the buffer and change nothing.
- **R114.** `consult-kmacro` MUST offer the last macro and the ring's, newest first, as
  `N: KEYS`, and play the one chosen.

### Lisp

- **R120.** The settings `defining-kbd-macro` and `executing-kbd-macro` MUST say, after
  every key at the top and every change of a recording or playback, whether a macro is
  recorded and whether one plays; setting either MUST fail with `kmacro-error`.
  `last-kbd-macro` MUST hold the last macro written as R5 says (`""` for none); setting it
  MUST make those keys the last macro (the one before going to the ring), `""` leaving
  none, and keys that do not read MUST fail and change nothing.
- **R121.** The Lisp functions of §3 MUST run the commands of their names with their
  arguments: `start-kbd-macro` with `#t` to append, `end-kbd-macro` with the repeat count,
  `execute-kbd-macro` with the keys (a macro's name as its string) and the count (1 by
  default), `call-last-kbd-macro` with the count as its prefix argument,
  `name-last-kbd-macro` and `insert-kbd-macro` with the name's string, `define-kbd-macro`
  with the name and the keys; `kbd` MUST return the keys with runs of blanks made one
  space. A count below 0 MUST fail before anything runs.

### Principals, prompts and time (seventh hardening pass)

- **R122.** Text another principal wrote or chose MUST NOT be typed as the owner's keys by
  `@`, from any register: besides the kill ring's and the named registers' (which only the
  owner's commands write, spec/input/evil.md#R124), the last search pattern (`@/`) when a
  search made for another principal (remote control's `search-forward`, a guarded package's)
  set it MUST be refused with `register-error`, as `@"` refuses another principal's kill.
- **R123.** A playback MUST only ever be started for the owner, whatever starts it: `.` of
  a change that ran a Lisp command (R22, spec/input/evil.md#R133) typed for another
  principal MUST NOT schedule a playback (which would type the owner's change as the
  owner at the next pump); it MUST fail with `effect-denied` as R70 says, or replay inline
  as that principal.
- **R124.** `last-kbd-macro` holds the owner's keystrokes, prompts' input among them: the
  setting MUST be read only by the owner (the owner's Lisp); a query or a `setting`
  notification for another principal (a guarded package, a remote-control client) MUST NOT
  give its value. `defining-kbd-macro` and `executing-kbd-macro` MAY be read by anyone.
- **R125.** Keys the owner typed while a macro played (R30) MUST NOT be typed into a
  secret prompt the playback stopped at (R52): they MUST be dropped when the playback stops
  with a secret prompt open, saying how many, as keys typed ahead of an owner-only question
  are (spec/security/grants-trust.md#R27, R46).
- **R126.** Keys a command asks to have typed MUST NOT hold the editor's thread without
  `C-g`: at the top (for the owner, no playback running, not inside `:normal` or `.`),
  `:normal` (and `:g/PAT/normal`), `@:` with a count, and `@` MUST be scheduled playbacks,
  played in slices (R45) after the command returns, stopped by `C-g` (R31), the whole of
  each one undo step (R27). `:normal`'s playback is one round a line: a key that fails, is
  bound to nothing or rings the bell ends that line's keys and the next line begins, and
  each line ends as `:normal` ends one (what is unfinished cancelled, a prompt aborted,
  normal state); its own keys are the owner's typed line and run external commands
  without asking until a macro is spliced into it (R62). `@:`'s playback types `:`, the
  line and `RET` that many times. Typed inside another command (a macro's key, `.`, a
  `:normal` inside `:normal`), an inline playback (R22), `:normal` and `@:` MUST stop once
  they have run `INLINE_TIME` (5 s), or as soon as the front end sets
  `Editor::interrupt_flag` (its `C-g`), saying how far they got (`:normal stopped after N
  of M lines: ...`, `@: stopped after N of M times: ...`). (As first written the rule
  bounded all of them by the invoke budget; round 7 made the top-level ones slice, as the
  owner runs `:%normal @a` over thousands of lines.)
- **R127.** A slice (R45) SHOULD end only where the editor is idle between key sequences
  (no pending keys, prefix argument, evil operator, register or character read), so that a
  key of another principal served between slices (which clears the pending keys,
  spec/security/principals.md#R49) never lands inside the macro's key sequence.
- **R128.** Before asking about an external command (R61), the playback MUST NOT go back
  and type keys again when anything but point, the pending key sequence, prefix argument,
  evil operator and a prompt's input changed since the stable point: a window split, a
  buffer made, a setting set, an evil state entered, a Lisp command run. It MUST stop as
  R61 says for an edit.
- **R129.** While a playback waits for a Lisp command (R20), only commands that invoke runs
  are the playback's (R60): an external command a timer's, a hook's or another Lisp
  command's code runs meanwhile MUST NOT be refused with `kmacro-external`.
- **R130.** A playback that waits for a Lisp command MUST stop, as R25 says, when the runtime
  running it is dropped (`reload-init`, `restart-lisp`) or dies: the wait MUST NOT outlive
  the invoke.
- **R131.** A name R110 accepts MUST read back in the control Lisp as an identifier, so that
  the form `insert-kbd-macro` writes (R112) loads: a name the reader takes as a number or
  as `.` (`1`, `+1`, `1e3`, `.`) MUST be refused with `kmacro-error` `Not a name for a
  macro: NAME`.
- **R132.** `kmacro-bind-to-key` (R111) MUST refuse a key that is a prefix (`C-x`) as it
  refuses one bound to a command, and MUST make a command name R110 accepts for any key it
  accepts (`C-c ,` included).
- **R133.** In a counter's format (R101) a width MUST be at most 64; a larger one is taken
  as 64.
- **R134.** A prompt accepted while recording with a candidate other than its input (the
  first-ranked one, or one moved to) MUST be recorded as that candidate's text typed in
  full before the key that accepted it, when the prompt's input was empty as the keys
  typed into it began, so that a playback takes that candidate however the candidates
  rank then. A prompt whose input was not empty then (a file name's directory) is
  recorded as typed. (D13.)
- **R135.** A playback of keys that came from outside edom (`@+`, `@*`, and `@"` while the
  kill ring's newest entry came from the pasteboard) MUST ask about each external command
  it runs: `y` lets that command run once, and the next external command is asked about
  again. Keys from outside spliced into a playing macro make the rest of it so. (D12, the
  owner's decision: other playbacks keep R60's one question.)


### Hardening, eighth pass (2026-11-24)

- **R136.** The `:` register (`@:`) MUST hold only an ex line the owner typed: a line a
  playback typed from keys that came from outside edom (R135) MUST NOT become it, nor a
  line whose command a playback was refused (R60, R135). Otherwise `@:` (which runs the
  line again with no question when its count is 1) runs a command the owner refused or never
  saw.
- **R137.** R125 MUST hold for every place the held keys would be typed into a secret:
  when the playbacks end while the selected buffer is a terminal whose program reads a
  password (`Editor::terminal_reads_secret`), the held keys MUST be dropped, saying how
  many, as at a password prompt.
- **R138.** The undo step a scheduled playback holds (R27) MUST take only the edits of its
  own keys and of the owner's commands they run: edits another principal makes between
  slices get steps of their own (spec/security/principals.md#R55).

## 5. State and persistence

In memory: the recording (its keys, the key sequence's start, its target, the keys it
appends to, the prompt open when it started), the last macro with its counter and format,
the ring, the registers, the register `@@` plays, the playbacks (keys, rounds, step, the
stable point, the question, the undo group), the held keys, the counter and its
format, the named macros, the edit buffers, the key that repeats. Nothing is written to
disk by edom: registers, the ring, the last macro and named macros are gone after a
restart, as Vim's registers are without a viminfo file; they are not in the session file.
A macro is kept by writing it into the owner's Lisp: `insert-kbd-macro` inserts the form
(R112) that an init file then runs.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `kmacro-error` | `Invalid register name: C` | R13 |
| `kmacro-error` | `No previously used register` | R14 |
| `kmacro-error` | `A keyboard macro has at most 100000 keys` | R40 |
| `kmacro-error` | `A keyboard macro repeats at most 1000000 times`, `A keyboard macro is played a count of 0 or more times` | R41 |
| `kmacro-error` | `A macro called by a macro cannot repeat until it fails (count 0)` | R21 |
| `kmacro-error` | `Keyboard macros nested too deeply` | R22 |
| `kmacro-error` | `Already defining a keyboard macro`, `Not defining a keyboard macro` | `start_kbd_macro`, `end_kbd_macro` |
| `kmacro-error` | `Not a key: WORD` | R5 |
| `kmacro-external` | `This macro runs NAME, which acts outside this buffer: not run yet` | R60 (the step's failure; the playback asks) |
| `effect-denied` | `PRINCIPAL may not run NAME: only the owner records and plays keyboard macros` | R70 |
| message | `WHAT stopped at key N (KEY), round R: WHY` | R24, R25, R26, R31, R42, R43, R52, R53, R60 to R62 |
| message | `Recording stopped: WHY` | R40, R50, R51 |
| message | `Register C is empty`, `Ignore empty macro`, `Quit: the keyboard macro being defined was dropped` | R14, R6, R4 |
| `kmacro-error` | `No keyboard macro has been defined`, `No keyboard macro defined`, `Only one keyboard macro is defined` | R82, R90, R93, R110 to R113 |
| `kmacro-error` | `Not a number: TEXT`, `A counter format has at most 200 characters` | R101 |
| `kmacro-error` | `Not a name for a macro: NAME`, `NAME is a command already, not a keyboard macro` | R110 |
| `kmacro-error` | `KEY runs COMMAND; unbind it first (keymap-unset)` | R111 |
| `kmacro-error` | `This buffer is not a keyboard macro's edit buffer`, `The line Macro: is gone` | R113 |
| `kmacro-error` | `This variable is read-only: the core keeps it` | R120 |

## 7. Security

Macros act as the owner and only the owner records or plays them (R70, R71). The invariant
in the project brief, "macros and agents may not run external commands without confirmation", is
R60: the gate is in `Editor::run_with`, where every command runs, so no key path (a
prompt's action, the ex line, `M-x`, a Lisp command a macro ran) gets past it.

By attacker (docs/threat-model.md):

- **Remote control and guarded packages** cannot start, end or play a macro (R70), and the
  keys they type are never recorded into the owner's (R71), so a client cannot plant keys
  in a macro the owner plays later, nor play one the owner recorded.
- **A question that grants something** (trust, a grant, remote control's yes) is never
  answered by a macro: its keys are not recorded and a playback stops before it (R52), and
  a prompt a timer or a package opened while a macro plays stops it (R53), so a macro
  cannot be made to answer a question it was not recorded for.
- **Secrets**: a password typed into a secret prompt, a page or a terminal's program is
  never in a macro (R50, R51), so neither the register, the last macro, nor a macro saved
  to the owner's Lisp holds one.
- **Denial of service by the owner's own macro** (a macro that calls itself, a huge
  count): bounded by R40 to R45 and R24, and `C-g` stops any playback between slices
  (R31).

R70's remote-control half crosses the socket
(`tests/integration/tests/remote_control.rs::a_client_cannot_play_or_record_a_keyboard_macro`)
and R124 the host; R71, and R70 for a guarded package, are tested with `with_principal`
only (D18).

## 8. Performance

A key with no macro recorded or played costs two comparisons and a counter. A playback's
slice holds the editor's thread at most `SLICE_TIME` plus one key's command (R45); keys
are fed through the same path as typed keys, so a key's cost is that key's. Recording
costs one push per key. Not measured with a bench yet.

## 9. Conformance

Tests are in `core/tests/kmacro.rs` unless a path is given.

| Rule | Test |
|---|---|
| R1, R2 | `q_records_into_a_register_and_at_plays_it` |
| R2 | `a_count_on_c_x_close_paren_plays_it_that_many_times_counting_the_recording` |
| R3 | `a_key_bound_to_nothing_is_left_out_of_the_recording` |
| R4 | `c_g_outside_a_prompt_drops_the_macro_being_recorded` |
| R5 | `keys_are_written_and_read_as_emacs_does` |
| R10 | `q_records_into_a_register_and_at_plays_it`, `an_upper_case_register_appends`, `core/tests/evil_registers.rs::a_recorded_macro_is_text_that_can_be_put_edited_and_yanked_back` |
| R12 | `the_mode_line_says_def_while_recording`, `c_x_paren_records_and_c_x_e_plays_and_e_repeats` |
| R13 | `a_register_that_is_not_one_is_refused` |
| R14 | `q_records_into_a_register_and_at_plays_it`, `a_count_plays_that_many_times_and_at_at_plays_the_last_register_again`, `core/tests/evil_registers.rs::a_recorded_macro_is_text_that_can_be_put_edited_and_yanked_back`, `core/tests/evil_registers.rs::at_colon_repeats_the_last_ex_line_and_at_at_repeats_that` |
| R15, R22 | `normal_plays_a_register_on_each_line_of_a_range` |
| R20 | `q_records_into_a_register_and_at_plays_it`, `tests/integration/tests/kmacro.rs::a_macro_runs_lisp_commands_through_the_runtime` |
| R23, R24 | `a_macro_that_calls_itself_runs_until_a_step_fails` |
| R24 | `a_count_of_zero_plays_until_a_step_rings_the_bell` |
| R25 | `a_failing_step_stops_the_playback`, `a_motion_that_cannot_be_made_stops_the_playback_and_says_where`, `core/tests/evil_registers.rs::a_register_that_types_an_unbound_key_or_too_many_stops_or_fails` |
| R26 | `a_motion_that_cannot_be_made_stops_the_playback_and_says_where`, `a_count_of_zero_plays_until_a_step_rings_the_bell` |
| R27 | `a_playback_is_one_undo_step`, `apply_macro_to_region_lines_plays_on_each_line_as_one_undo_step` |
| R30, R31 | `keys_typed_while_a_macro_plays_wait_and_c_g_stops_it` |
| R40, R41 | `macros_and_counts_are_bounded` |
| R40 | `core/tests/evil_registers.rs::a_register_that_types_an_unbound_key_or_too_many_stops_or_fails` |
| R50 | `a_secret_prompt_ends_the_recording_before_its_keys` |
| R52 | `a_question_only_the_owner_answers_is_not_recorded_and_stops_a_playback` |
| R60, R61 | `an_external_step_is_asked_about_once_per_playback` |
| R62 | `an_external_step_inside_normal_is_asked_about_at_the_top_and_stops_inline` |
| R70, R71 | `only_the_owner_records_and_plays_macros` |
| R70 | `tests/integration/tests/remote_control.rs::a_client_cannot_play_or_record_a_keyboard_macro` |
| R80 | `c_x_paren_records_and_c_x_e_plays_and_e_repeats`, `f3_inserts_the_counter_while_recording_and_f4_plays`, `c_u_c_x_paren_plays_the_last_macro_and_appends_to_it` |
| R81 | `a_count_on_c_x_close_paren_plays_it_that_many_times_counting_the_recording` |
| R82 | `c_x_paren_records_and_c_x_e_plays_and_e_repeats`, `a_count_of_zero_plays_until_a_step_rings_the_bell` |
| R83 | `c_x_paren_records_and_c_x_e_plays_and_e_repeats`, `the_ring_turns_swaps_forgets_and_plays_its_second` |
| R6, R90 | `the_ring_turns_swaps_forgets_and_plays_its_second` |
| R93 | `apply_macro_to_region_lines_plays_on_each_line_as_one_undo_step` |
| R100 | `f3_inserts_the_counter_while_recording_and_f4_plays`, `the_counter_is_set_added_to_formatted_and_inserted` |
| R101 | `the_counter_is_set_added_to_formatted_and_inserted` |
| R110, R112 | `a_named_macro_is_a_command_and_insert_kbd_macro_writes_it_for_an_init_file` |
| R111 | `bind_to_key_binds_the_last_macro` |
| R113 | `edit_kbd_macro_edits_the_keys_in_a_buffer` |
| R114 | `consult_kmacro_picks_a_macro_to_play` |
| R120 | `lisp_reads_and_sets_the_macro_variables_and_executes_keys` |
| R121 | `lisp/control/tests/control-test.rkt::"keyboard macro functions run the core's commands (decision 0173)"`, `core/tests/kmacro.rs::lisp_reads_and_sets_the_macro_variables_and_executes_keys` |
| R61 | `an_external_command_run_through_m_x_is_asked_about_and_typed_again` |
| R121 | `execute_kbd_macro_takes_a_string_as_keys_even_when_a_macro_has_that_name` |
| R122 | `at_slash_types_only_the_owners_own_search` |
| R123 | `core/tests/evil_dot.rs::a_dot_typed_for_another_principal_plays_no_macro` |
| R124 | `only_the_owner_reads_last_kbd_macro`, `lisp-host/src/host.rs::sandbox_tests::a_sandbox_query_with_no_live_invoke_is_not_the_owners` (through the host) |
| R125 | `keys_held_during_a_playback_are_dropped_at_a_password_prompt` |
| R126 | `normal_over_five_thousand_lines_completes_in_slices_as_one_undo_step`, `c_g_stops_a_long_normal`, `normal_and_at_colon_inside_a_macro_stop_after_their_time_or_on_c_g` |
| R127 | `a_slice_ends_only_between_key_sequences` |
| R128 | `a_playback_that_made_a_buffer_stops_rather_than_go_back_and_ask` |
| R129 | `only_the_waited_invokes_commands_are_the_playbacks` |
| R130 | `a_playback_waiting_for_a_dropped_runtime_stops` |
| R131 | `names_that_read_as_numbers_are_refused` |
| R132 | `bind_to_key_refuses_a_prefix_and_takes_punctuation` |
| R134 | `a_candidate_taken_while_recording_is_taken_again_at_playback` |
| R60, R135 | `keys_from_the_pasteboard_ask_about_each_external_command` |
| R136 | `core/tests/kmacro.rs::a_refused_line_a_macro_typed_is_not_the_colon_register` (a refused line; the foreign-keys case shares the check, untested apart) |
| R137 | `core/tests/terminal.rs::keys_held_during_a_playback_are_not_typed_into_a_terminals_password_read` |
| R138 | `core/tests/principals.rs::another_principals_edit_does_not_join_the_owners_held_undo_step` (the insert visit's held step; a playback's goes through the same `command_group`) |

Not checked by a test yet: R11, R21's count 0, R91,
R42, R43, R44, R45 (the session's slices and `Engine::next_deadline`), R51, R53, and R20's
wait for a Lisp command in the background. R27 is checked only for a macro of normal-state
keys, not one that enters insert state. R133's cap is untested. R128 is checked for a
buffer made, not for a window split, a state entered or a Lisp command run (the same
check, `kmacro_can_go_back`). R130 is checked at the core (`kmacro_lisp_gone`), not
through the session's `reload-init`. R60 for keys a playback
types into a terminal's program or a page (`terminal-pass-key` and `web-pass-key` are
`external`, so the gate in `Editor::run_with`, core/src/editor.rs:1615, asks before the
first) is not checked by a test.

## 10. Divergences

- **Registers hold macros only.** Resolved (EV-0034): registers hold text and macros
  alike, as Vim's (`"ap` puts a macro, `"ay$` makes one; spec/input/evil.md#R121).
- **`@:`** Resolved (EV-0034): it runs the last ex line again (spec/input/evil.md#R122).
- **Keys a page or a terminal's program takes end a recording** (R51); Emacs records
  them. edom cannot tell a password there from other text.
- **A playback is one undo step** (R27), with Emacs's keys too, as Vim's `@a` is; in
  Emacs what one `undo` takes back after a macro depends on its command loop's undo
  boundaries.
- **`kmacro-bind-to-key` reads a key as text** (`C-c m`), not by the key typed, and
  refuses a key bound to another command rather than asking to replace it (R111).
- **`execute-kbd-macro` from Lisp plays after the command that calls it** (R20), not
  inside it as Emacs's does: the Lisp command goes on before the keys are typed.
- **Not built:** `C-x C-k l` (`kmacro-edit-lossage`; edom keeps no lossage), `C-x q`
  (`kbd-macro-query`), `C-x C-k SPC` (`kmacro-step-edit-macro`), `C-x C-k x`
  (`kmacro-to-register`), `C-x C-k d` (`kmacro-redisplay`). Emacs's
  `(defalias 'NAME (kmacro "KEYS"))` is not read by the control Lisp: `insert-kbd-macro`
  writes `(define-kbd-macro NAME "KEYS")`, and elisp-lite has no `kmacro` objects.
- **A count of 0 stops at a round that changed nothing** (R24); Emacs's goes on until an
  error, which a macro whose commands never fail never reaches. edom's loops stop at the
  first step that changes nothing (spec/input/commands.md R79).

### Seventh hardening pass

Both divergences marked resolved since the sixth pass were checked against the code and
stay resolved: registers hold text and macros alike (`evil_store_macro` writes the keys as
text, `evil_register_keys` reads any register's text as keys, core/src/evil/registers.rs:567,
586; the cited test puts, edits and yanks a macro back and plays it), and `@:` runs the last
ex line again (core/src/kmacro.rs:1448, tested with a count and with `@@`).

- **D1. `@/` plays a search pattern another principal set (R122).** Resolved (round 7, 2026-11-24): `Editor::search` keeps whom the last search was made for (`last_search_by`, core/src/search.rs); `@/` refuses one made for another principal with `register-error` `The last search was made for NAME: it is not typed as keys`, and `@#` refuses a buffer without a file (`The other buffer has no file: its name is not typed as keys`). Test: `at_slash_types_only_the_owners_own_search`. As found: `Editor::search` sets
  the last search for whoever runs it (core/src/search.rs:204), and `search-forward` is
  among the commands any principal runs without asking (core/src/principal.rs, `EDITS_ONLY`).
  `@/` reads it as keys with no principal check (core/src/evil/registers.rs:431), so a
  remote-control client or a guarded package can choose keys the owner's `@/` types as the
  owner. External commands are still asked about (R60) and owner-only questions stop it
  (R52), but any other command the owner may run is typed. The module's claim that
  "nothing a client wrote is ever played as the owner's keys by `@`"
  (core/src/evil/registers.rs:18-20) does not hold for `/`. `@#` likewise types another
  buffer's name, which for a web page is a name its title chose.
- **D2. `.` of a Lisp change typed for another principal plays as the owner (R123).** Resolved (round 7): `kmacro_play_dot` begins with `kmacro_owner_only`; `.` for another principal plays nothing and says `... may not run evil-repeat: only the owner records and plays keyboard macros`. Test: `core/tests/evil_dot.rs::a_dot_typed_for_another_principal_plays_no_macro`. As found:
  `kmacro_play_dot` (core/src/kmacro.rs:852) pushes a scheduled playback without
  `kmacro_owner_only`, unlike every other way in (R70). A remote-control client the owner
  allowed `evil-repeat` (a grant for that command) typing `.` after the owner's change that
  ran an owner's Lisp command (core/src/evil/repeat.rs:482) gets the change typed again at
  the next pump with no principal acting: as the owner, with the owner's keys held
  meanwhile (R30). External commands are never in a change `.` repeats, so the damage is
  the owner's own non-external Lisp command run again. The same gap is recorded from
  evil's side as spec/input/evil.md#R143.
- **D3. `last-kbd-macro` is readable by every principal (R124).** Resolved (round 7): `setting_query` refuses `last-kbd-macro` to any principal but the owner with `effect-denied` (core/src/lisp_settings.rs); the setting is not among the Lisp-defined settings that `setting` notifications carry. Test: `only_the_owner_reads_last_kbd_macro`. As found: `kmacro_sync` stores the
  last macro's keys as a core setting (core/src/kmacro.rs:1693), and `setting_query` serves
  any core setting to whoever asks (core/src/lisp_settings.rs:459), a guarded package and a
  remote-control client included. The macro holds what the owner typed into prompts and
  buffers while recording (never a password, R50), so a guarded package can read the
  owner's recent keystrokes.
- **D4. Held keys are typed into the password prompt a playback stopped at (R125).** Resolved (round 7): when the playbacks are over and a secret prompt is open, `kmacro_next_key` drops the held keys and says `N keys typed while the macro played were dropped: a password prompt is open` (`kmacro_drop_typeahead_at_secret`). Test: `keys_held_during_a_playback_are_dropped_at_a_password_prompt`. As found: When
  a playback stops at a secret prompt (R52) the held keys are typed next
  (core/src/kmacro.rs:991, 1001) into it. A secret prompt a macro's key opened is not
  guarded against typed-ahead keys (`guarded` is `owner_only || !owner_key`,
  core/src/minibuffer.rs:903, and a playback's keys count as the owner's), so keys meant as
  commands, `RET` among them, become a password sent to whatever asked (ssh, sudo). They
  are not secret, so nothing leaks, but a failed attempt can lock an account. An owner-only
  question is safe: it is always guarded and the question delay drops them.
- **D5. Inline playbacks and `@:` are not bounded in time (R126).** Resolved (round 7): at the top, `:normal` and `@:` with a count are scheduled playbacks in slices, which `C-g` stops, one undo step (`kmacro_play_normal`, `evil_run_pending_normal`, `evil_repeat_ex`), and `@` inside `:normal` is spliced into its playback; typed inside another command they stop after `INLINE_TIME` (5 s) or when the front end sets `Editor::interrupt_flag`, saying how far they got. The shell does not set the flag yet (it reads keys on the thread that is busy). Tests: `normal_over_five_thousand_lines_completes_in_slices_as_one_undo_step`, `c_g_stops_a_long_normal`, `normal_and_at_colon_inside_a_macro_stop_after_their_time_or_on_c_g`. As found: `kmacro_play_inline`
  types to the playback's end with no slice and no `C-g` (core/src/kmacro.rs:925; only
  scheduled playbacks slice, :1020): up to `PLAY_KEYS_MAX` keys for each line of
  `:%normal 1000000@a`. `@:` runs the ex line up to `REPEAT_MAX` times in one loop
  (core/src/kmacro.rs:1460). Either freezes edom until it ends; nothing is lost.
- **D6. A slice can end inside a key sequence (R127).** Resolved (round 7): a slice ends only where `kmacro_idle` holds (evil's pending register added to it), or past twice its keys or time wherever it is, so a macro that never comes back to idle still lets the event loop run. Test: `a_slice_ends_only_between_key_sequences`. As found: The slice check
  (core/src/kmacro.rs:1020-1031) ends a slice after `SLICE_KEYS` keys or `SLICE_TIME`
  whatever is pending. Remote-control requests are served at the pump before the playback
  goes on; a client's key there clears the macro's pending keys (principals R49), so the
  macro's next key is read alone: `C-x` then `C-f` becomes `forward-char`, and the macro
  goes on doing something else than it was recorded to.
- **D7. Going back before the question only undoes point (R128).** Resolved (round 7): `Stable` also keeps the buffer's evil state, the buffers (but an open prompt's), the window layout's revision and how many Lisp commands playbacks ran; `kmacro_can_go_back` needs them unchanged, else the playback stops (R61's message now says `after changing more than point`). A setting set by a command typed since is not detected. Test: `a_playback_that_made_a_buffer_stops_rather_than_go_back_and_ask`. As found: `kmacro_can_go_back`
  (core/src/kmacro.rs:1313) checks only that nothing but prompts was edited and that the
  buffer is the same; `kmacro_ask_external` restores point and pending input only. Keys
  since the stable point that split a window, made a buffer, set a setting, entered visual
  state or ran a Lisp command that then read a prompt (aborted, so its command fails and is
  run again) are typed a second time after the yes, doing their effect twice, or, for a
  toggled state such as visual, the opposite.
- **D8. Unrelated Lisp is refused external commands while a macro waits (R129).** Resolved (round 7): `kmacro_may_run` takes a command as the playback's only when it runs for the invoke the playback waits for (`Editor::invoke_now`). Test: `only_the_waited_invokes_commands_are_the_playbacks`. As found:
  `kmacro_may_run` takes any command run for Lisp while the playback waits as the macro's
  (core/src/kmacro.rs:1231-1232): a timer's or a hook's external command fails with
  `kmacro-external`, and the refusal is left in `refused` until the next key clears it.
- **D9. A playback waits forever for a dropped runtime's command (R130).** Resolved (round 7): `drop_runtimes` (lisp-host/src/session.rs), which `reload-init` and `restart-lisp` call, calls `Editor::kmacro_lisp_gone`, which stops a playback waiting for a Lisp command, saying `...: the Lisp runtime was restarted while it waited for a Lisp command`; the keys held meanwhile are typed after it. Test: `a_playback_waiting_for_a_dropped_runtime_stops`. As found:
  `restart_lisp` and `reload_init` (lisp-host/src/session.rs:806, 716) drop the runtimes and
  abandon their background invokes without telling the playback (`kmacro_lisp_done` is
  called only for completions, lisp-host/src/session.rs:1074). A playback in `WaitingLisp`
  then holds every key the owner types (R30; past 256 they are dropped) until `C-g`, with
  no message saying why. A runtime that dies fails its background invokes and is safe.
- **D10. `insert-kbd-macro` can write a form that does not load (R131).** Resolved (round 7): `macro_name_ok` refuses `.` and the names `reads_as_number` takes as numbers (`1`, `+1`, `1e3`, `1/2`, `.5`, `+inf.0`). Test: `names_that_read_as_numbers_are_refused`. As found: `macro_name_ok`
  (core/src/kmacro.rs:1613) accepts `1`, `+1`, `1e3` and `.`; `define-kbd-macro` is syntax
  that takes an identifier (lisp/control/main.rkt, `define-kbd-macro`), so the form
  `insert-kbd-macro` writes for such a name breaks the init file it is saved in.
- **D11. `kmacro-bind-to-key` binds over a prefix, and refuses keys with punctuation
  (R132).** Resolved (round 7): a key that resolves to a prefix is refused (`KEY is a prefix key; bind the macro to a key that is not one`), and other characters of the key become `=` and their code in hex in the name (`kmacro-key-C-c_=2c`). Test: `bind_to_key_refuses_a_prefix_and_takes_punctuation`. As found: It checks the key with `describe_key` (core/src/kmacro.rs:1935), which is `None`
  for a prefix (core/src/editor.rs:2530), so `C-x` is bound to the macro in the global
  keymap for the session, over `C-x C-s` and the rest. A key with a character outside
  R110's set (`C-c ,`) becomes the name `kmacro-key-C-c_%` (core/src/kmacro.rs:1927), which
  R110 refuses: the binding fails with `Not a name for a macro`.
- **D12. One yes lets the rest of the playback run any external command (R60, rules
  unsure).** Decided by the owner and resolved (round 7): one yes per playback stays for macros the owner recorded; keys that came from outside edom (`@+`, `@*`, `@"` of a pasteboard item) ask about each external command, a yes for that one run (R135). Test: `keys_from_the_pasteboard_ask_about_each_external_command`. As found: The question names only the first external command (core/src/kmacro.rs:1294);
  `external_ok` then covers every external command of the playback, those of macros spliced
  into it later included. With `@+`, text a web page put on the pasteboard is typed as keys:
  an owner who says yes to `terminal-pass-key` to send it to a terminal has also said yes to
  whatever else it runs. A safer rule would ask again for each external command not yet
  named; R60 says otherwise, so this is recorded for the owner to decide.
- **D13. A prompt answered by `RET` takes the top candidate as it ranks at playback.** Resolved (round 7): the candidate taken is recorded, typed in full (R134; `kmacro_note_chosen`, called from `minibuffer_accept`). Test: `a_candidate_taken_while_recording_is_taken_again_at_playback`. As found: A
  macro recorded as `M-x sav RET` ran the command ranked first then; history and picks can
  rank another first later, and the playback runs that one (Emacs with ranked completion
  does the same). An external one is asked about by name (R60); a local one is one undo
  step (R27).
- **D14. `execute-kbd-macro` takes a string naming a named macro as that macro.** Resolved (round 7): the command reads its text as keys unless its third argument is true; the control Lisp and elisp-lite pass a symbol's name with it. Test: `execute_kbd_macro_takes_a_string_as_keys_even_when_a_macro_has_that_name`. As found: The
  command looks the text up among named macros before reading it as keys
  (core/src/kmacro.rs:2706), so `(execute-kbd-macro "dd")` plays a macro named `dd` when one
  exists rather than typing `d d`. Emacs takes a string as keys and only a symbol as a name;
  the control Lisp's `execute-kbd-macro` already passes a symbol's name, so a string could
  always be keys.

### Eighth hardening pass (2026-11-24)

D1 to D14 marked resolved in round 7 were checked against the code and stay resolved: D1
(`last_search_by`, set where the one search sets the pattern, core/src/search.rs:207-208;
`@/` and `@#` refused as keys, core/src/evil/registers.rs:434-461), D2 (`kmacro_play_dot`
behind `kmacro_owner_only`, core/src/kmacro.rs:1038), D3 (core/src/lisp_settings.rs:460-472;
but see spec/security/principals.md D23: a query the host answers for no principal is the
owner's), D4 (core/src/kmacro.rs:1215-1230, for a password prompt only: D16), D5
(`kmacro_play_normal`, `evil_run_pending_normal`, `evil_repeat_ex`, the inline loops bounded
by `INLINE_TIME` and `kmacro_interrupted`), D6 (`kmacro_idle`, core/src/kmacro.rs:754-762,
and the twice-the-bound escape, :1264-1273), D7 (`Stable`'s new fields, :1313-1323), D8
(`invoke_now`, :1509), D9 (`kmacro_lisp_gone` in `drop_runtimes`; a runtime that dies fails
its invokes into `kmacro_lisp_done`, lisp-host/src/host.rs:1356-1375), D10, D11, D13 (the
candidate typed in full only when it has no control character and fits, :718-741) and D14
(both Lisps pass the third argument for a symbol only). Every cited test exists and reaches
the failure path it names.

- **D15. `@:` runs a line refused or typed by keys from outside (R136; medium).**
  Resolved (round 8, 2026-11-24): the `:` prompt's callback notes the line after running
  it, and not when a playback of foreign keys typed it or its command was refused
  (`kmacro-external`). As found:
  `evil_note_ex_line` keeps any line accepted while no principal acts
  (`core/src/evil/registers.rs:671-675`), and the `:` prompt's callback notes it before it
  runs it (`core/src/evil/ex.rs:591-593`). So keys `@+` typed from a page's text,
  `:!curl ... | sh<CR>`, become the `:` register even when the owner said no to the shell
  command R135 asked about; a later `@:` (count 1) runs `evil_ex_execute` on it at once, no
  playback and no question (`core/src/kmacro.rs:1787-1802`); with a count it is a playback of
  the owner's own, with one question (R60) instead of R135's each. Found by reading.
- **D16. Held keys are typed into a terminal's password read (R137; medium).**
  Resolved (round 8, 2026-11-24): `kmacro_drop_typeahead_at_secret` also drops the held
  keys when the terminal with the keyboard reads a password, saying so. As found:
  `kmacro_drop_typeahead_at_secret` (`core/src/kmacro.rs:1215-1230`) looks only at the
  minibuffer. When a playback ends in a terminal whose program then reads a password (a
  macro that ran `sudo` in a terminal; TERM-0052 tells such reads,
  `Editor::terminal_reads_secret`, core/src/terminal.rs:1157), the keys the owner typed
  meanwhile, meant as commands, are typed into the password read. Reported by the
  terminals part of this pass, checked here.
- **D17 (resolved, round 8, 2026-11-24, with principals D24). Other principals' edits between slices join the playback's undo step (R138,
  R27; low).** See spec/security/principals.md D24: the group stays held between slices
  (`core/src/kmacro.rs:1354-1357`, :1727-1730) and `command_group` hands it to any native
  command (`core/src/editor.rs:2147-2151`). With round 7's sliced `:%normal` over thousands
  of lines, a remote client's edit made meanwhile is undone with the macro's. Found by
  reading.

### Ninth pass (2026-11-24)

D15, D16 and D17 marked resolved in round 8 were checked against the code and hold. D15:
the `:` prompt's callback runs the line first and notes it only when no playback of
foreign keys typed it and its command was not refused `kmacro-external`
(`core/src/evil/ex.rs:592-602`); a line the owner's own playback typed whose external
command the owner then said yes to is noted after the yes, as R136 allows. D16:
`kmacro_drop_typeahead_at_secret` drops the held keys when the terminal with the keyboard
reads a password (`core/src/kmacro.rs:1225-1250`); the test drives a terminal whose
program turns echo off. D17: `command_group` gives the held group only to a native command
run for the owner (`core/src/editor.rs:2148-2156`); remote control's commands and a
principal's get their own step. A Lisp batch keeps its invoke's group as before.

- **D18. R70 and R71 are tested inside the core for a guarded package (R70, R71; test
  does not cross the boundary).** `core/tests/kmacro.rs::only_the_owner_records_and_plays_macros`
  makes the principal acting with `with_principal` (:449-471) and feeds keys or runs the
  macro commands under it; no test has a guarded package's Lisp command `run-command`
  `kmacro-start-macro`, `call-last-kbd-macro` or `execute-kbd-macro` through the host, nor
  sets `last-kbd-macro` or a register with `setq`/`evil-set-register` from the sandbox
  runtime. `kmacro_owner_only` (`core/src/kmacro.rs:1770-1781`) trusts that
  `acting_principal` is set, which is the host's to do (spec/security/principals.md D23
  was a host answering as the owner). Found by reading.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D18** Resolved in part: R70 for a guarded package goes through the host
  (`lisp-host/src/boundary_tests.rs::the_owners_commands_are_refused_to_a_guarded_package`:
  `kmacro-start-macro`, `call-last-kbd-macro`); R124's read through the real runtime
  (`tests/integration/tests/boundary.rs`). Still to do: R71 and `setq last-kbd-macro` from the
  sandbox.

### Tenth pass (2026-11-24)

Rechecked against the code after the inversion (SEC-0166); nothing new found here. R71
holds by the core's own state: `kmacro_record_key` keeps no key while a principal acts or
deferred keys are replayed (`core/src/kmacro.rs:660-664`), remote control's `keys` are
fed with serving on (`lisp-host/src/session.rs:1161-1164`), and a key a package's keymap
was waited for is dropped, not replayed, when it was another principal's
(spec/security/principals.md D18). Since protocol 21 the principal R70 and R124 rely on
comes from the host's `principal_of` (`lisp-host/src/host.rs:536-554`): a request from a
hook's or timer's run, or from a thread, that names no package is `(unknown)`'s and is
refused the macro commands as any other principal is; only a request naming an init file
is the owner's. What is left is the owner's own code run later for another principal
(spec/input/commands.md D-C3): such a callback runs with no acting principal and so may
start or play a macro and write a register as the owner, but only as the owner's code
chooses. R71 and `setq last-kbd-macro` from the sandbox are still to do through the
boundary (D18).
