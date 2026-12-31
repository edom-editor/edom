# Minibuffer

## 1. Scope

This part is reading answers from the owner: the minibuffer and its prompts (native
`Prompt`s, and the control Lisp's readers `read-string`, `read-from-minibuffer`,
`completing-read`, `y-or-n-p`, `yes-or-no-p`, `read-number`, `read-passwd`,
`read-file-name`, `read-directory-name`, `read-char`, `read-buffer`), completion (matching,
ranking, the order of what the owner picked before), the candidate list's size, history,
concealed (secret) input, prompts opened from outside a command (hooks, callbacks, init
files), the annotations interface the marginalia package fills, embark's actions and
export, and the contract an export offers the wgrep package.

It does not cover what each picker finds (project files, ripgrep searches, lines, imenu:
`docs/design/decisions/pickers.md`), the URL prompt's candidates (`core/src/history`), how
the front end draws the candidate list, the keymap machinery (spec/keymaps.md), or the
effect classes a prompt's command runs under (spec/commands.md).

## 2. Terms

- **Minibuffer**: a text node directly under the tree's root, named ` *minibuffer*`,
  created by the first prompt and reused; it belongs to no workspace.
- **Prompt**: one request to read a string: prompt text, candidates or a completion
  source, whether a match is required, initial input, an action (a command named to
  receive the answer, or a closure), and options (category, preview, owner-only, history,
  takes-input, an extra layer, secret, sorted-by-use list, order, dynamic).
- **Active prompt**: the one open prompt (`Editor::minibuffer()`), with a serial number
  that increases with every prompt opened.
- **Origin**: the buffer that was current when the prompt opened.
- **Input**: the minibuffer's text. For a prompt with a completion source the input is
  split into a **base** (the first `base_len(input)` bytes, `~/src/` of `~/src/ma`), which
  selects the candidates, and a **pattern**, the rest, which is matched.
- **Candidate**: a text (matched and returned; for a sourced prompt the base followed by
  the text, its *full* form) and an optional annotation (shown, not matched).
- **Matches**: indices of the candidates that match, best first. **Selected**: an index into
  the matches, or none (the input itself is selected).
- **Component**: a whitespace-separated piece of the pattern, folded to lower case.
- **Category**: what the candidates are, named as marginalia names categories: `picker`,
  `file`, `buffer`, `bookmark`, `url`, `command`, `variable`, `package`, `theme`,
  `workspace`, `project`, `kill-ring`, `face`, `unicode-name`.
- **History**: a named list of accepted answers, oldest first.
- **Picks**: per list name, what the owner accepted from a prompt's list, most recent first
  (`core/src/picks.rs`). A prompt's **list** is the one it names (`sorted_by_use`), else
  its category's or history's (R102); the list `file` also holds every file opened.
- **Kept order**: a prompt made with `keep_order` (`Source`): its candidates' order means
  something (choices, a log, a list already most recent first).

## 3. Interface

### Commands (keys in the layer `minibuffer` unless said)

| Command | Effect | Keys | Rules |
|---|---|---|---|
| `exit-minibuffer` | local | `RET`, `C-;` | R20 |
| `exit-minibuffer-with-input` | local | `M-RET` | R21 |
| `minibuffer-keyboard-quit` | local | `C-g`; `ESC` in `minibuffer-normal` and `minibuffer-emacs` | R22 |
| `minibuffer-complete` | reversible | `TAB` | R23 |
| `minibuffer-next-candidate`, `minibuffer-previous-candidate` | local | `C-n`/`<down>`, `C-p`/`<up>`; `j`/`k` in `minibuffer-normal` | R15 |
| `previous-history-element`, `next-history-element` | local | `M-p`, `M-n` | R31 |
| `minibuffer-delete-char-or-directory`, `minibuffer-delete-word-or-directory` | reversible | `DEL`, `M-DEL` | R24 |
| `y-or-n-p-insert-y`, `y-or-n-p-insert-n` | local | `y`/`Y`, `n`/`N` in `y-or-n-p-map` | R42 |
| `marginalia-cycle` | local | `M-A` | R52 (package `marginalia`) |
| `embark-export` | local | `C-. E`, `C-c C-e` | R60 |
| `embark-copy`, `embark-kill-buffer` | local | `C-. w`, `C-. k` | R62 |
| `embark-other-window`, `embark-delete-file`, `embark-rename-file` | external | `C-. o`, `C-. d`, `C-. r` | R62 |
| `export-goto`, `export-refresh` | external | `RET`; `g r` (normal), `g` (evil off) in an export | R61 |
| `execute-extended-command` | local | `M-x` | R70 |
| `delete-minibuffer-contents` | local | `s-DEL` | `spec/web/browser#R89` |
| `set-candidate-rows` | local | none | R33 |
| `wgrep-finish-edit`, `wgrep-abort-changes`, `wgrep-mark-deletion` | (package `wgrep`) | `C-c C-c`/`Z Z`, `C-c C-k`/`Z Q`, `C-c C-d` | R65 |

### Settings

| Setting | Type | Default | Notes |
|---|---|---|---|
| `candidate-rows` | `size`: a positive number of rows, or `"N%"` with N from 1 to 100 | `"40%"` | R33 |
| `popup-rows` | `size` | `"40%"` | the completion popup at point; same rule |
| `savehist-mode` | boolean (a global minor mode) | `#f` | R71 |
| `completions-sort` | one of `historical`, `alphabetical`, `nil` (`#f`) | `historical` | R104 |

### Rust (`edom_core`, re-exported in `edom_api`)

`Prompt::new(prompt, action)`, `Prompt::call(prompt, f)`, `.candidates(Vec<Candidate>)`,
`.completion(impl CompletionSource)`, `.require_match(bool)`, `.initial_input(s)`,
`.history(name)`, `.category(Category)`, `.preview(bool)`, `.owner_only()`, `.secret()`,
`.takes_input(bool)`, `.layer(name)`, `.sorted_by_use(list)`, `.keep_order()`.
`CompletionSource::category` (a source's own category; `PathCompletion`'s is `file`).
`Category::picks_list()`. `Editor::completions_sort()`, `CompletionsSort`,
`COMPLETIONS_SORT`.
`Candidate::new`, `Candidate::annotated`. `PromptAction::{Command, Call}`,
`AfterPrompt::{Done, Run { command, prefix_arg, args }}`. `CompletionSource` (`base_len`,
`candidates`, `enters`). `Editor::prompt(Prompt)`, `abort_prompt()`, `minibuffer()`,
`minibuffer_buffer()`, `main_buffer()`, `prompt_history(name)`,
`minibuffer_replace_candidates(serial, ...)`, `candidate_annotation(i)`,
`refresh_annotations()`, `candidate_rows()`, `set_candidate_rows`, `record_pick`,
`pick_order`, `set_picks_file`, `set_savehist_file`, `savehist_mode`, `savehist_flush`,
`lisp_read(request, LispRead)`, `take_lisp_answers()`,
`lisp_read_open()`, `lisp_read_withdraw(request)`, `exported_places(buffer)`,
`set_exported_place_line`, `is_export(buffer)`, `exported_entry_at(buffer, pos)`.
`Minibuffer`: `buffer`, `origin`, `serial`, `prompt`, `owner_only`, `require_match`,
`candidates`, `base`, `category`, `matches`, `matched(i)`, `selected`,
`selected_candidate`, `progress`, `results_revision`.

Services and events for packages: `service::Annotate` (`fn(&AnnotationRequest) ->
Option<String>`), `service::ExportBusy` (`fn(&Editor, BufferId) -> Option<String>`), the
event `embark-after-export-hook` (argument: the export's buffer). `ExportedPlace { entry,
prefix, file, buffer, line }`; the text property `export-entry`; the core's `read-only`
property.

### Protocol

`read-from-minibuffer` (`docs/reference/protocol.md` section 7, versions 14 and 15): fields
`invoke` (or `()`), `prompt`, `initial`, `candidates`, `require-match`, `history`,
`category`, `kind` (`y-or-n`, `secret`, `file`, `directory`, `char`), `dir`, `default`,
`package`. Reply: `(ok TEXT)` or `(error "quit" "Quit")`.

### Lisp (`lisp/control`)

As `docs/reference/lisp-api.md` "Reading from the minibuffer": `read-string`,
`completing-read` (with `#:category`), `y-or-n-p`, `yes-or-no-p`, `read-number`,
`read-passwd`, `read-file-name`, `read-directory-name`, `read-char`, `read-buffer`, and the
`quit` condition.

## 4. Behaviour

Rules are numbered in groups of ten by topic; a number skipped between groups was never
used.

### Opening and closing

- **R1.** `prompt` MUST fail with `minibuffer-active` ("Command attempted to use minibuffer
  while in minibuffer") while a prompt is active; there are no recursive minibuffers.
- **R2.** Opening a prompt MUST: set the minibuffer's text to the initial input with point
  at its end (not an undoable step of the prompt); give the minibuffer an undo history of
  its own, keeping the editor's to restore; set aside the origin's held insert group; make
  the minibuffer current; with evil on put it in insert state; turn on `minibuffer` in the
  minibuffer, `minibuffer-normal` while evil is in normal state with no operator pending,
  `minibuffer-emacs` while evil is off, and the prompt's own layer if it names one; give it
  the origin's input method (none for a secret prompt); and match the initial input (R10).
- **R3.** Edits in the minibuffer MUST be transactions of the one log but MUST NOT enter the
  origin's undo history; edits made below an open prompt (in other buffers) join the
  editor's history.
- **R4.** Closing a prompt (accepted or not) MUST restore the editor's undo history, make the
  origin current in the evil state it was left in, drop the minibuffer's own state, and,
  when the origin was in insert state, take its held group up again so the insert goes on
  as one step. A preview MUST put back what the origin's window showed (R35).
- **R5.** Accepting MUST record the answer in the prompt's history (R30) and picks (R32),
  close the prompt, and then, once the command that accepted has finished, run the action:
  a `PromptAction::Command` runs that command with the answer as its one argument; a closure
  is called with it as a native command is, in one undo group. `AfterPrompt::Run` runs a
  further command as the key's outcome (a Lisp command is handed back as a
  `RemoteInvocation`).
- **R6.** A prompt opened by a principal other than the owner MUST be accepted only by that
  principal, and its action runs as it; another principal's accept MUST fail with
  `effect-denied` ("P may not accept a prompt it did not open").

### Matching and ranking

- **R10.** After every command and batch, when the minibuffer's revision changed and its text
  differs from the last input matched, the candidates MUST be matched again. For a dynamic
  prompt the input is handed to its worker instead and matches arrive by
  `minibuffer_set_results`.
- **R11.** A candidate MUST match a pattern when every component (in any order) is a
  subsequence of the folded candidate and matches it in an *orderless* way (a substring;
  word prefixes: the component split where a word ends, each piece found in order at a word
  boundary, needing two or more pieces; an initialism: two or more characters each found in
  order at a word boundary), or, failing that, as *flex* (the subsequence alone). Word
  characters are alphanumeric. An empty pattern matches every candidate.
- **R12.** A match's tier MUST be `Exact` (folded candidate equals the folded, trimmed
  input), `Prefix` (starts with it), `Orderless`, or `Flex` (some component matched only as
  flex), in that order of preference. Each component MUST be scored as fzf's second
  algorithm scores (16 a character, boundary bonuses 8 to 10, the first character's bonus
  doubled, gaps −3 then −1 each, runs keeping their first bonus), over at most the first
  1024 characters.
- **R13.** With the default order (`Best`) matches MUST sort by tier, then place among the
  owner's picks of the prompt's list (never picked last), then score (higher first), then
  length in characters (shorter first), then the source's order. With `keep_order`
  (`Source`) they sort by tier, then place among the picks, then the source's order. With
  an empty pattern every candidate is listed, picked ones first in either order. What the
  place is follows `completions-sort` (R104); a prompt with no list has none.
- **R14.** After matching, the first match MUST be selected, except that a sourced prompt
  whose pattern is empty or blank selects the input (so `RET` accepts what is typed), and no
  matches selects nothing.
- **R15.** Moving the selection by N MUST wrap over the matches plus, when any input is
  acceptable (no required match), one more place: the input itself.
- **R16.** A list of 16384 candidates or more (two parts of 8192) MUST be matched in parts on
  at most 4 threads, giving the same order as one thread; a shorter one is matched on the
  editor's thread.

### Keys

- **R20.** `exit-minibuffer`: in a takes-input prompt it MUST accept the input as typed;
  else with a candidate selected, accept its full form (or, when the source says the
  candidate *enters*, as a directory does, put it in the input and keep the prompt open);
  with none selected, accept the input when no match is required or when the input equals a
  candidate's full form (R21); otherwise say `No match` and keep the prompt.
- **R21.** `exit-minibuffer-with-input` MUST accept the input as typed, whatever is
  selected, except that a prompt requiring a match refuses (`No match`) input that equals no
  candidate's full form (the base followed by its text: a path in a file prompt).
- **R22.** `minibuffer-keyboard-quit` MUST close the prompt without an answer, end
  describe-key reading and say `Quit`; outside a prompt it fails with `no-minibuffer` ("No
  prompt is active"). A prompt closed without an answer does not run its action.
- **R23.** `minibuffer-complete` MUST replace the input with the selected candidate's full
  form; with none, say `No match`; in a dynamic prompt say `Nothing to complete here`; in a
  URL prompt it is the URL prompt's completion.
- **R24.** `DEL` MUST delete the character before point, and `M-DEL` the word before it; in a
  file prompt with point at the end of an input ending in `/`, both delete its last
  directory, and `M-DEL` deletes back to the `/` before point. In evil's normal state `DEL`
  moves left.
- **R25.** The minibuffer commands MUST fail with `no-minibuffer` when no prompt is active.
- **R26.** An owner-only prompt (and every secret one) MUST be accepted only by a key the
  owner pressed: `exit-minibuffer` and `exit-minibuffer-with-input` without a key (run by
  Lisp) MUST fail with `effect-denied` ("Only a key typed by the owner answers this
  question"); and every Lisp batch that would change the minibuffer's node, or move a node
  into it, MUST be refused (SEC-0069).

### History, picks, sizes

- **R30.** An accepted, non-empty answer MUST be appended to the prompt's history (removing
  an equal older entry), keeping at most 100 per history. Histories are kept in memory, and
  across runs while `savehist-mode` is on (R71). A secret prompt keeps none, whether
  `history` was given before or after `secret`.
- **R31.** `previous-history-element` with count N MUST show the entry N places older,
  stashing the typed input the first time; `next-history-element` newer, past the newest
  the stashed input. Past the oldest it MUST say `No older input in the history`,
  past the stash `No newer input, and no default`, and without a history `No
  history`, changing nothing.
- **R32.** A prompt with a list (R102) MUST record an accepted answer that is one of its
  candidates' full forms as a pick of the list (a file prompt's as its absolute path, R105).
  A list's order MUST be its picks, most recent first (decision 0200; it was the 5 most
  recent then by frequency before). A list keeps at most 200 picks, the most recent; a pick
  not repeated for 365 days is forgotten and not offered first; at most 100 lists are kept,
  the least recently picked from going first.
- **R33.** `candidate-rows` MUST give the rows the candidate list shows at most: N rows (at
  least 1), or N percent of the rows the frame's text area has room for, rounded down and at
  least 4. A value that is not a `size` MUST be refused by the setting's type;
  `set-candidate-rows` without an argument MUST fail with `bad-input`; it says `NAME: N rows`
  or `NAME: P% of the height`.
- **R34.** A dynamic prompt's worker MUST hand the minibuffer at most 1000 matching
  candidates (`PICKER_LIMIT`) with `Progress { matched, total, running, note }`; a search
  starts once its input has 3 characters, 50 ms after the last change, and stops at 20 000
  matches. The editor thread MUST NOT match, list or wait for a dynamic prompt.
- **R35.** A prompt with `preview` MUST show the selected candidate's place in the origin's
  window while open, and put back the window's buffer, point and first line when it
  closes; accepting then goes to the place for good. A file larger than 1 MiB is not read
  to preview a match in it. A directory `find-file` selects is shown as the package that
  shows directories lists it, unless it has more than 500 entries, and its buffer goes
  with the prompt if the preview made it.

### Lisp readers

- **R40.** `read-from-minibuffer` MUST open a prompt whose answer goes back to the request:
  `(ok TEXT)` when accepted, `(error "quit" "Quit")` when the prompt closes any other way
  (checked after every command). Its candidates keep their given order (`keep_order`),
  after the picks of its category's list, else of its history (`history:NAME`), when it
  has candidates and names one (R102); a file or directory read is a file prompt (R105).
  When the invoke that asked ends first, the prompt MUST be closed and no reply sent.
  `reload-init` withdraws an open Lisp prompt.
- **R41.** A Lisp prompt inside a `pure` command MUST be refused with `effect-denied`; one
  while any prompt is open with `minibuffer-active`; a `kind` other than the five, or a
  `category` other than `command`, `variable`, `package`, `theme`, `workspace`, `buffer`,
  `bookmark`, `project`, with `bad-input`. With `invoke` `()` (version 15) it is held to no
  effect class.
- **R42.** Kind `y-or-n` MUST turn on `y-or-n-p-map` (precedence 401), where `y`, `Y`, `n`,
  `N` accept `y` or `n` at once.
- **R43.** Kind `secret` MUST draw the input as bullets (the minibuffer's node is
  `concealed`), keep no history whatever `history` says, use no input method, be owner-only
  (R26), and when the prompt closes empty the input and replace the text of every insert and
  delete the log recorded in the minibuffer since it opened with U+2022 bullets, one per
  character. Remote control's prompt events never carry its input.
- **R44.** Kinds `file` and `directory` MUST complete as paths from `dir` (expanded against
  the default directory of the buffer keys act on; that directory when absent), the input
  starting as `dir` abbreviated (`~/...`), ending in `/`, followed by `initial`. The answer
  MUST be the absolute path the input names relative to `dir`, or `default` (expanded
  against `dir`) when the input is left as it started. With `require-match`, a path that
  does not exist (for `directory`, is not a directory) MUST say `[No match]` and open the
  prompt again with what was typed.
- **R45.** Kind `char` MUST answer with the first character typed, as a one-character string,
  as soon as the input has one; `RET` on an empty input answers `""`.
- **R46.** The runtime MUST send the command's queued edits before the request and ask again
  for what it knew of the buffer after the answer. While a command waits, other invokes,
  hooks and callbacks run; the waiting command's budget stands still (spec/commands.md R48).
- **R47.** Outside a command: a hook function that asks MUST wait, the hook's later functions
  running after it in order, and `C-g` ends that function only; a process callback waits the
  same way; an init file that asks waits with the editor up, the files after it loading after
  the answer, and `C-g` stops that file; a setting's watcher that asks fails with
  `not-running`.

### Annotations (marginalia's contract)

- **R50.** For a prompt whose category is annotated (all but `picker` and `url`), the
  annotation of a shown candidate MUST be the first non-`None` answer of the `Annotate`
  providers to `AnnotationRequest { category, base, text, note }`, `note` being the
  candidate's own annotation; an empty answer shows none (marginalia's `none`, R52); with no
  provider answering (none enabled, or none knows the candidate) it is the candidate's own
  annotation. For other prompts it is the candidate's own annotation.
- **R51.** Annotations MUST be asked for only for candidates shown, once each per (base,
  text) while the prompt is open (cached); `refresh_annotations` empties the cache.
- **R52.** `marginalia-cycle` MUST cycle the open prompt's category between detailed, brief
  and no annotations, the choice holding for the category for the session.

### Embark and export

- **R60.** `embark-export` MUST leave the prompt and put the candidates it shows into a new
  buffer, one per line in its order, after one header line (`PROMPT INPUT`), each line's
  start marked with the text property `export-entry` holding its number; a search's are all
  its matches, not only those shown. The buffer's name is `*Embark Export: INPUT*` (made
  unique). Then `embark-after-export-hook` MUST run with the buffer.
- **R61.** In an export, `RET` (`export-goto`) MUST go to what the line at point stands for: a
  place (search match, line, reference) in another window, a file (visited), a buffer
  (switched to), or the prompt's action run on the line's candidate. `export-refresh` MUST
  run a search export's search again with the same input in the same directory, and MUST be
  refused while an `ExportBusy` provider says the export has edits not written back.
- **R62.** Each `C-.` action MUST leave the prompt first and then act from the origin on the
  selected candidate: `w` copies it to the kill ring (a file's absolute path, a buffer's
  name, a match's or line's text); `k` removes a buffer, asking first with unsaved changes;
  `o` opens a file, match or buffer in another window; `d` deletes a file after a yes,
  leaving buffers that visit it; `r` reads a new name and renames the file, refusing a name
  that exists, buffers following it.
- **R63.** `exported_places(buffer)` MUST list, for an export of places, each line's
  `ExportedPlace`: its entry number, the length in characters of its `file:line:` prefix,
  its file (or `None` for a line of the export's origin buffer), the origin buffer, and its
  line there counted from 0. `set_exported_place_line` moves an entry's line after an edit.
- **R64.** The wgrep package, on `embark-after-export-hook` for a places export, MUST make
  the buffer writable and the prefixes and line ends read-only (the core's `read-only`
  property), so only each line's text can change.
- **R65.** `wgrep-finish-edit` MUST replace each changed line's file line with its text (the
  file opened if no buffer visits it), one transaction per file, and save the buffers; a
  line whose file line no longer has the text it had at export MUST be skipped, marked
  (face `wgrep-conflict`) and reported, the rest applied. `wgrep-abort-changes` MUST give
  the lines their exported text back. `wgrep-mark-deletion` MUST mark the line at point so
  its file line is deleted when the edits are applied (face `wgrep-delete`). The mode line
  says how many lines have unapplied edits. With the package disabled, an export is a
  read-only list.

### M-x

- **R70.** `execute-extended-command` MUST prompt `M-x ` (or `N M-x ` with a prefix argument
  N), with every command as a candidate, category `command`, a match required, sorted by the
  picks of the list `commands`, and run the command accepted with that prefix argument.

### Histories across runs

- **R71.** With `savehist-mode` on (off by default; Emacs's savehist), the histories MUST be
  read once from the file `set_savehist_file` names (the app's: `minibuffer-history` beside
  the session), each history's saved entries going before this run's answers (an answer in
  both keeping its newer place, at most 100 kept), and the file MUST be written with
  owner-only permissions in the background 2 s after each answer that changed a history,
  and at quit. Turned off, the file is no longer written and keeps what it has. A file that
  cannot be read (section 5) MUST NOT be read nor written over; the mode stays on for the
  run's histories and says why. Secret prompts keep no history (R43), so none of their input
  reaches the file.

### Lisp readers (continued)

- **R72.** `read-char` MUST return the character typed, and `#\return` for `RET` on an empty
  input, whose protocol answer is `""` (R45).

### The prompt's lifecycle

- **R73.** A prompt MUST go through these states only: *open* (made current, keys go to
  it) → *accepted* (an accept passed R20/R21, R6 and R26; the answer recorded) → *closed*,
  its action run once after the accepting command (R5); or *open* → *closed* without an
  answer (`C-g`, `ESC`, its opener ending, `abort_prompt`, `reload-init`, the runtime
  exiting, the origin buffer killed, a prompt the action itself replaced). A closed prompt
  MUST NOT be accepted, answered or have its action run again: a second accept, an
  `exit-minibuffer` after it closed, and a stale serial (`minibuffer_replace_candidates`
  with an old serial, a dynamic worker's late results) MUST change nothing.
- **R74.** Whatever closes a prompt MUST leave the editor as R4 says (origin current, its
  undo history and evil state back, preview undone), including when its opener died: when
  the Lisp runtime exits or restarts while a Lisp prompt is open, the prompt MUST be closed
  without an answer at once, not at the next key.
- **R75.** At most one prompt is open (R1). Questions that ask the owner about a grant or a
  trust MUST queue (in the order asked) while a prompt is open and open after it closes;
  any other request to open a prompt while one is open MUST fail at once with
  `minibuffer-active` and MUST NOT replace, append to or reorder the open one.
- **R76.** A prompt that opens other than as the direct effect of the owner's last key
  (opened by a hook's function, a timer, a process callback, an idle or background Lisp
  command, a package loading, auto-revert's questions, remote control, or a command that
  ran after a delay) MUST ignore keys for 500 ms (editor's monotonic clock) as R31 of
  spec/keymaps.md does for owner-only questions, so keys typed for the buffer cannot
  answer it; the keys MUST be dropped, not queued into the prompt.
- **R77.** The pending keys MUST be cleared when a prompt opens (spec/keymaps.md R84), and
  a prompt's first key MUST be looked up on its own in the prompt's layers.

### Bounds

- **R78.** A prompt from Lisp or a package MUST have at most 100000 candidates; a request
  with more MUST fail with `bad-input` ("a prompt takes at most 100000 candidates") and
  open nothing. A candidate's text MUST be at most 4096 characters and an annotation at
  most 200; longer ones MUST be cut when stored. The prompt text MUST be at most 500
  characters, cut when longer.
- **R79.** The prompt text, candidates and annotations MUST be drawn with control
  characters (U+0000 to U+001F but tab, U+007F to U+009F) and bidirectional controls
  (U+202A to U+202E, U+2066 to U+2069, U+200E, U+200F) removed, as titles are (SEC-0101).
- **R80.** Matching a static list after a key MUST take at most 16 ms on the editor thread
  (editor's monotonic clock, release build) for 100000 candidates of 100 characters; R16's
  threads are joined within that bound.
- **R81.** The minibuffer's input MUST be at most 64 KiB (bytes, UTF-8): an insert that would
  pass it MUST be refused with `bad-input` and leave the input as it was.
- **R82.** An answer longer than 4096 characters MUST NOT be kept in a history (it is still
  the answer); at most 200 histories MUST be kept, the least recently used dropped first,
  so the histories file stays under its 16 MiB limit.

### Principals

- **R83.** A prompt opened for a principal other than the owner MUST say so: its prompt text
  MUST start with `[NAME] ` (the package's name, or `remote control`), which Lisp and the
  package cannot choose or remove, so it cannot pass as edom's own question or as the
  owner's password prompt. A question about a grant or a trust MUST NOT be opened for such
  a principal.
- **R84.** A prompt opened for a principal other than the owner MUST use a history of its own
  (its name and `/` before the history's), so `M-p` in it never shows the owner's answers;
  a secret prompt opened for it keeps none (R43).
- **R85.** While a prompt opened by one principal is open, every other principal (remote
  control's keys, a guarded package's batches and `run-command`, a page, a terminal's
  program) MUST NOT change its input, candidates, selection or answer: remote control's
  `keys` MUST be answered `busy` (spec/platform/remote-control.md R33, a13b804a); a batch
  into the minibuffer from another principal MUST be refused with `effect-denied`; and
  R26 holds for owner-only and secret prompts whoever opened them.
- **R86.** The input of a secret prompt MUST NOT be readable by anyone but the action that
  receives it: not by a Lisp query, not through the kill ring or the pasteboard (`C-k`,
  `C-w`, `M-w`, `M-DEL` in it store nothing, spec/emacs-editing.md R90), not by undo after
  the prompt closed (R43), not by `describe-*`, *Messages*, remote control's events or the
  session file, and not by an input method (R43). R89 is the full list of where a secret
  must not go.
- **R87.** `M-RET` (`exit-minibuffer-with-input`) in a file prompt that requires a match MUST
  compare the input with the candidates' full forms (R21, f8b83287), and the key's outcome
  MUST be reported as `exit-minibuffer` once the prompt's action runs (549fa2c5).

### Hardening, second pass (2026-11-21)

- **R88.** Who *asked* for a prompt MUST be recorded apart from who may accept it. An
  owner-only or secret prompt asked for while a principal other than the owner acts (a
  guarded package's `read-passwd`, `read-from-minibuffer` of kind `secret`) has no opener
  (spec/security/principals.md#R23: only the owner's key accepts it), but it MUST still be
  that principal's for R83's label (`[NAME] Password: `), R84's own history, and the
  rate of spec/security/principals.md#R36 (at most 5 prompts in 10 s): being owner-only
  MUST NOT exempt a principal's prompt from any of them, so a guarded package cannot open
  an unlabelled, unlimited password prompt that passes as edom's own.
- **R89.** (The secrets rule; other parts cite it.) Text typed into a secret prompt (R43,
  `read-passwd`, `Prompt::secret`) MUST reach only the prompt's action, as its answer. It
  MUST NOT reach, while the prompt is open or after it closes:
  1. the kill ring, the system pasteboard (spec/input/emacs-editing.md#R90) or any of
     evil's registers (spec/input/evil.md#R128);
  2. a minibuffer history or the histories file (R30, R43, R71), or the picks file (R32);
  3. the undo log in readable form after the prompt closes (R43), nor, while it is open,
     any reader of the log: the undo visualizer (R94), Lisp queries
     (spec/security/principals.md#R28, spec/core/text.md#R89), change summaries
     (spec/input/settings-hooks-modes.md#R78);
  4. the session file (the minibuffer is never saved, spec/core/session.md), an auto-save
     file (the minibuffer visits no file), or a per-file undo history
     (spec/core/transactions.md);
  5. *Messages*, the echo area, `*remote-control*`'s log, standard error or any log;
  6. `describe-*` output, which-key, and the mode line;
  7. remote control's replies and events (spec/platform/remote-control.md: `state`'s
     `input` is null and a concealed buffer's `text` is null);
  8. an input method (R43), a spell checker or any mode that reads a buffer's text
     (R93), a language server or any other process;
  9. evil's `.` repeat record (spec/input/evil.md): keys typed into a secret prompt
     taint the change (spec/input/evil.md#R134), and are never typed again by `.`;
     keys typed into other prompts a change's own key opened are recorded.
  The prompt's action is the end of edom's duty: what the action does with its answer is
  the action's (a Lisp `read-passwd` caller gets the string).
- **R90.** While a secret prompt is open, a principal other than the owner MUST NOT learn
  how many characters have been typed or when: `point`, `point-max` and `rev` of the
  concealed buffer MUST be refused to it as text queries are, and no change summary of the
  concealed buffer MUST be queued for it (spec/input/settings-hooks-modes.md#R78). (The
  owner sees the bullets; keystroke timing is what this protects.)
- **R91.** R85 made exact: while a prompt opened by principal P (the owner included) is
  open, for any principal Q other than P, (a) a Lisp batch whose buffer is the minibuffer
  or whose tree operations touch it, and (b) a native command run for Q while the
  minibuffer is the buffer keys act on (`self-insert-command`, `delete-backward-char`,
  `minibuffer-next-candidate`, `minibuffer-previous-candidate`, `minibuffer-complete`,
  `previous-history-element`, `next-history-element`, `minibuffer-keyboard-quit` and
  every other command of `EDITS_ONLY`) MUST be refused with `effect-denied` (`Q may not
  change a prompt it did not open`), not only for owner-only prompts, so a guarded
  package's timer cannot rewrite, reselect or close the owner's `M-x`, file name or
  query-replace prompt before the owner's `RET`.
- **R92.** The histories file (R71) is input: reading it MUST keep at most 200 histories
  (R82), at most 100 entries per history (R30), and drop entries longer than 4096
  characters and history names longer than 200 characters, as answers are held when
  kept.
- **R93.** No minor mode, package or service MUST read the text of a concealed buffer:
  `jinx-mode` (spell checking), completion at point, a language server's document sync
  and any `Annotate` provider MUST treat the concealed minibuffer as empty, whether the
  mode was turned on there by the owner, by Lisp, or for an earlier prompt in the same
  (reused) minibuffer.
- **R94.** The undo visualizer MUST NOT draw the text of a change to a concealed buffer:
  opened while a secret prompt is open, its diff lines for the minibuffer's steps MUST show
  bullets (one per character) or nothing, and its buffer MUST NOT keep a secret's text after
  the prompt closes.
- **R95.** R81's bound MUST hold for every path that changes the input: a key, a native
  command, a text-only Lisp batch, and a Lisp batch that mixes text and tree operations.

### Hardening, third pass (2026-11-22)

- **R96.** A prompt belongs to the frame it opened in (the focused frame then), and only
  keys typed in that frame's window reach it (spec/input/keymaps.md#R101). While it is open,
  when the system gives another edom window the keyboard (a click, `Cmd-backtick`, Mission
  Control), the front end MUST raise the prompt's window again and drop the keys typed in
  the other, saying so; and R76's delay restarts when the prompt is seen again
  (spec/input/keymaps.md#R102). A question MUST never be answered from a window that does
  not show it.
- **R97.** While a secret prompt is open and edom is the active application, the front end
  MUST turn on macOS's Secure Event Input (`EnableSecureEventInput`), so that no other
  process's event tap or keyboard monitor (any application given Input Monitoring or
  Accessibility) sees the keys of the secret. It MUST turn it off when the prompt closes
  (accepted, aborted, its opener gone, the runtime restarting), when edom stops being the
  active application, and before edom exits or after its shell panics, each enable balanced
  by one disable: Secure Event Input left on stops other applications' global keys
  (aerospace's among them) everywhere. If edom exposes text to the accessibility API, a
  concealed buffer MUST be exposed as a secure text field (no value).
- **R98.** Matching (R10 to R16) MUST compare both sides in one Unicode normalisation form
  (NFC) after case folding: macOS file names may be stored decomposed (NFD, as HFS+ wrote
  them and as files copied from such volumes keep them) while keys type composed text, so
  `café` typed MUST match a file whose name is `cafe` followed by U+0301. The answer stays
  the candidate's text as given (a file's name as the file system gave it).


### Hardening, eighth pass (2026-11-24)

- **R99.** An answer into whose input a marked pasteboard item was put (a password
  manager's, by `C-y`, `C-r +`, `C-r "`, `s-v` or any yank; spec/input/emacs-editing.md#R29)
  MUST be kept nowhere an answer is kept: not in the prompt's history (so not in
  `savehist-mode`'s file), not in the picks, not as the last search (`/`, `n`) or the last
  ex line (`:`, `@:`), and not in a recorded macro as text. The answer itself is still given
  to the prompt's command.

### Hardening, ninth pass (2026-11-24)

- **R100.** A prompt another principal opened (R88) MUST keep its picks apart from the
  owner's as it keeps its history (R84): accepting it MUST NOT record a pick in the
  owner's lists (`commands`, `buffers`, `bookmarks`, ...) or write the picks file
  (spec/core/session.md), and its candidates MUST NOT be ordered by the owner's picks, so
  a guarded package or remote control neither reorders what the owner's `M-x` offers first
  nor learns from the order which commands, buffers or files the owner uses most.

### Recency (decision 0200)

- **R102.** A prompt that names no list (`sorted_by_use`) MUST have one by default: a file
  prompt that lists a directory (category `file` with a completion source) `file`;
  otherwise, for a prompt that does not keep its order, has no other completion source,
  is not dynamic and is not owner-only, its category's (`commands`, `themes`,
  `workspaces`, `bookmarks`, else the category's name: `variable`, `package`, `face`,
  `unicode-name`), or with no category its history's (`history:NAME`). Buffer, project,
  picker, URL and kill-ring prompts have none by category: the first two list the most
  recently used first already, the others keep their own ranking or order. A prompt with
  neither (yes/no, transient choices, a page's question) has none.
- **R103.** A secret prompt MUST have no list, whatever it names: its answer is never a
  pick, and nothing orders it. An owner-only question MUST NOT get a list by default
  (R102), so the answer the owner gave last is never first by habit (`always` at a page's
  permission question); a file prompt's is the exception, since `RET` with nothing typed
  takes the input there (R14) and the order never answers by itself. Another principal's
  prompt has none (R100).
- **R104.** `completions-sort` MUST say what the place of R13 is: `historical` (the
  default), the candidate's place among the picks of the prompt's list; `alphabetical`,
  its place in alphabetical order (folded) for a prompt that does not keep its order, and
  none for one that does; `nil` (`#f` is taken as `nil`), none. Another value MUST be
  refused by the setting's type. Picks are recorded whatever it says. The project file
  picker's picks follow it too (`historical` only).
- **R105.** A file prompt that lists a directory MUST order the directory's entries by the
  list `file`: the entries whose absolute path was picked at a file prompt or opened
  (`note_file_opened`, the recent files) most recently first, then the directory's order;
  an entry not in that directory never moves. A remote directory is not ordered. `RET`
  with no pattern still takes the input (R14), entering a directory and `DEL` behave as
  before (R20, R24), and a pick is kept as its absolute path without a final `/`. A file
  prompt listing paths whole (recent files) keeps its order unless it names a list, and is
  then ordered by each path made absolute.
- **R106.** A prompt that completes paths (`PathCompletion`) MUST have the category `file`
  (`Category::Files` with the source's directory) unless it says another, so that every
  file prompt (find-file, write-file, a page's upload and folder questions, a download's
  "save to", `trust-directory`, `approve-library`, the undo history's purge, `pdf-save-as`,
  embark's rename, dired's create-directory, copy and rename, magit's diff of two files) is
  annotated (R50) and ordered (R105) as find-file's. An upload question MUST NOT preview:
  it is the page's window, and nothing of the listing, its annotations or its order goes
  to the page; only the path the owner accepts does (web/browser R110, R152).

### Hardening, tenth pass (2026-11-24)

- **R101.** A prompt's candidates exported (`embark-export`) or collected from a prompt
  another principal opened (R88) MUST keep that opener: running a line of the export runs
  the prompt's action for the opener (spec/security/principals.md#R25), never for the
  owner, or the export of such a prompt's action MUST be refused (`not-for`) and only its
  text exported. An export is a way to accept a prompt (R86) and MUST NOT turn another's
  action into the owner's.

## 5. State and persistence

In memory: the minibuffer node, the active prompt (with its saved undo history and held
group, matches, selection, history position and stash, annotation cache, progress), the
accepted action waiting to run, the opener principal, histories by name (lost at exit
unless `savehist-mode` is on), the open Lisp read and the answers not yet sent.

On disk: the picks file beside the session (`picks`), written in the background 2 s after
the last pick with owner-only permissions (`write_private`), and read when set. Its format:

```
file    = { comment-line } "(edom-picks" ws "(version 1)" ws "(seq " int ")" { ws list } ")"
comment-line = ";;" text newline
list    = "(list " string { ws pick } ")"
pick    = "(" string ws int(seq) ws int(last-pick, seconds since 1970) ws int(uses) ")"
```

A file over 16 MiB, not UTF-8, not starting with `(edom-picks`, or of another version
MUST NOT be read nor written over: `set_picks_file` fails with `file-error` ("The picks in
PATH were not read: WHY; the file is kept as it is") and picks last until edom quits.
Malformed entries are skipped; old picks are pruned on reading (R32). A missing file is an
empty one.

The histories file (R71), written as the picks file is:

```
file    = { comment-line } "(edom-histories" ws "(version 1)" { ws history } ")"
history = "(history " string { ws string(entry, oldest first) } ")"
```

The same refusals hold for it (over 16 MiB, not UTF-8, not starting with `(edom-histories`,
another version: `file-error`, "The minibuffer's histories in PATH were not read: WHY; the
file is kept as it is"). Empty entries are skipped.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `minibuffer-active` | `Command attempted to use minibuffer while in minibuffer` | R1, R41 |
| `no-minibuffer` | `No prompt is active`, `Not in the minibuffer` | R22, R25, R42 |
| `effect-denied` | `Only a key typed by the owner answers this question` | R26 |
| `effect-denied` | `P may not accept a prompt it did not open` | R6 |
| `effect-denied` | (a `pure` command's prompt) | R41 |
| `bad-input` | `read-from-minibuffer reads plain, y-or-n, secret, file, directory or char, not K`; `a prompt's category is ..., not C` | R41 |
| `bad-input` | `set-candidate-rows takes a number of rows or a percentage ("40%")` | R33 |
| `quit` | `Quit` | R40 |
| `not-running` | (a watcher's read) | R47 |
| `file-error` | as section 5 | picks file, histories file |
| `bad-input` | `a prompt takes at most 100000 candidates` | R78 |
| `bad-input` | (the input's limit) | R81 |
| `effect-denied` | (another principal's batch into the minibuffer) | R85 |
| message | `No match`, `Nothing to complete here`, `No history`, `No older input in the history`, `No newer input, and no default`, `[No match]`, `Quit` | as above |

## 7. Security

A prompt acts for the principal that opened it (R6). Questions that grant something outside
the editor (extensions, grants, certificates, trust) are owner-only: only a real key accepts
them and Lisp cannot type into them (R26, SEC-0059, SEC-0069). A key pressed less than
500 ms after such a question appears is ignored (spec/keymaps.md R31, SEC-0086). Secrets
leave no trace in history (so none in the histories file), input methods, the transaction
log or remote control (R43, SEC-0078). Candidates and annotations from Lisp and packages are
text, never evaluated. The picks file holds what the owner picked and the histories file
what the owner answered, so both are written private (mode 0600).

By attacker (docs/threat-model.md):

- **A guarded package** (its commands, hooks, timers) opens prompts labelled with its name
  (R83), with its own histories (R84), bounded and cleaned (R78, R79); only it accepts
  them (R6); it cannot accept, type into or change another's (R85), open an owner-only
  question, or read a secret being typed (R86, R89), nor its length or timing (R90). A
  prompt it opens from a hook or timer cannot take keys typed for the buffer (R76). It
  cannot change a prompt another opened, the owner's ordinary prompts included (R91), and
  its password prompts are labelled and rate-limited as its others are (R88).
- **The remote-control client** is told `busy` while any prompt it did not open is open
  (R85), never sees a secret's input (R43), and its prompts are labelled (R83).
- **A web page or a terminal program** with the keyboard does not have it while a prompt is
  open: the prompt's layers precede, and keys typed as the prompt appears are dropped
  (R76).

R85's guarded-package half, R86, R88, R89 and R90 are tested with the principal set in the
core (`core/tests/principals.rs`'s `run`, `with_principal`), never by a `read-from-minibuffer`
or `run-command` that comes through the Lisp host (D-M3). R85's remote-control half crosses
the socket (`tests/integration/tests/remote_control.rs`).

## 8. Performance

- Matching allocates nothing per candidate beyond its key, folds each candidate once when
  the prompt opens, and splits long lists over threads (R16).
- Dynamic prompts keep matching off the editor thread (R34):
  `core/tests/pickers.rs::a_slow_rg_does_not_hold_up_the_editor`,
  `core/tests/pickers.rs::only_the_best_candidates_are_handed_to_the_minibuffer`.
- Annotations are computed only for what is shown:
  `packages/marginalia/tests/marginalia.rs::a_large_prompt_annotates_only_what_it_shows`.
- Benches (ignored tests): `core/tests/pickers.rs::measure_the_pickers_own_latency`,
  `core/tests/pickers.rs::measure_two_hundred_thousand_files`,
  `core/tests/history.rs::ten_thousand_pages_keep_the_prompt_responsive`.

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `core/tests/minibuffer.rs::a_prompt_inside_a_prompt_is_rejected_with_a_message` |
| R2 | `core/tests/minibuffer.rs::the_minibuffer_is_a_text_node_that_a_prompt_makes_current`, `core/tests/minibuffer.rs::the_minibuffer_layers_are_on_only_while_it_prompts`, `core/tests/minibuffer.rs::with_evil_the_prompt_starts_in_insert_state_and_escape_aborts_from_normal_state` |
| R3 | `core/tests/minibuffer.rs::minibuffer_edits_are_logged_but_never_in_the_buffers_undo_history`, `core/tests/minibuffer.rs::an_edit_below_an_open_prompt_joins_the_buffers_history`, `core/tests/minibuffer.rs::evil_u_after_a_prompt_undoes_the_buffer_not_the_prompt` |
| R4 | `core/tests/minibuffer.rs::closing_a_prompt_restores_the_buffer_and_the_evil_state`, `core/tests/minibuffer.rs::a_command_chosen_from_insert_state_joins_the_visit_to_insert_state` |
| R5 | `core/tests/minibuffer.rs::a_prompt_can_name_the_command_that_receives_the_answer`, `core/tests/minibuffer.rs::a_prompt_closure_can_fail_edit_or_open_the_next_prompt` |
| R11 | `core/src/minibuffer.rs::tests::components_match_in_any_order_ignoring_case`, `core/src/minibuffer.rs::tests::components_match_as_word_prefixes_and_initialisms`, `core/src/matching.rs::tests::flex_matches_characters_in_order_anywhere`, `core/src/minibuffer.rs::tests::matching_handles_non_ascii_text` |
| R12, R13 | `core/src/matching.rs::tests::ties_go_to_the_candidate_with_fewer_characters_not_bytes`, `core/src/minibuffer.rs::tests::exact_matches_rank_first_then_prefixes_then_the_rest_by_score`, `core/src/matching.rs::tests::exact_prefix_and_orderless_matches_rank_above_flex_ones`, `core/src/matching.rs::tests::runs_and_word_starts_score_higher_and_gaps_cost`, `core/src/matching.rs::tests::shorter_candidates_win_ties`, `core/src/matching.rs::tests::use_comes_after_the_tier_and_before_the_score`, `core/src/matching.rs::tests::a_list_in_source_order_keeps_it_within_a_tier`, `core/src/matching.rs::tests::a_list_in_source_order_puts_its_picks_first_then_keeps_its_order`, `core/tests/minibuffer.rs::typing_filters_and_ranks_the_candidates`, `core/tests/minibuffer.rs::non_ascii_input_filters_and_is_returned_intact` |
| R14, R15 | `core/src/minibuffer.rs::tests::selection_wraps_and_includes_the_input_only_when_any_input_is_acceptable`, `core/tests/minibuffer.rs::selection_moves_with_the_emacs_keys_and_wraps`, `core/tests/minibuffer.rs::j_and_k_move_the_selection_in_evil_normal_state` |
| R20, R21 | `core/tests/minibuffer.rs::m_ret_with_a_required_match_takes_a_candidates_full_form`, `core/tests/minibuffer.rs::m_ret_takes_the_input_whatever_is_selected` |
| R20 | `core/tests/minibuffer.rs::a_required_match_rejects_input_that_matches_nothing`, `core/tests/minibuffer.rs::a_prompt_without_candidates_reads_any_string`, `core/tests/evil_ex.rs::rret_runs_what_is_typed_not_the_first_completion` |
| R22 | `core/tests/minibuffer.rs::escape_and_c_g_abort_without_evil` |
| R23 | `core/tests/minibuffer.rs::tab_completes_the_input_to_the_selected_candidate` |
| R24 | the distribution's del_in_a_file_prompt_goes_up_a_directory, the distribution's del_elsewhere_deletes_a_character_and_m_del_a_word |
| R25 | `core/tests/minibuffer.rs::the_minibuffer_commands_fail_outside_a_prompt` |
| R30, R43 | `core/tests/special_and_yank.rs::a_secret_read_keeps_no_history`, `core/tests/minibuffer.rs::savehist_mode_keeps_the_histories_across_runs` |
| R31 | `core/tests/minibuffer.rs::the_ends_of_a_history_say_so_and_change_nothing` |
| R32 | `core/tests/picks.rs::a_prompt_that_opts_in_offers_its_picks_first`, `core/tests/picks.rs::m_x_offers_the_commands_run_last_first`, `core/src/picks.rs::tests::the_most_recent_come_first_however_often_the_others_were_picked`, `core/src/picks.rs::tests::old_picks_are_forgotten`, `core/src/picks.rs::tests::a_list_keeps_at_most_its_share` |
| R102 | `core/tests/picks.rs::prompts_are_ordered_by_their_categorys_or_historys_picks_by_default` |
| R103 | `core/tests/picks.rs::owner_only_questions_and_secrets_are_not_ordered_or_remembered` |
| R104 | `core/tests/picks.rs::completions_sort_says_how_lists_are_sorted` |
| R105 | `core/tests/picks.rs::a_file_prompt_offers_the_files_opened_in_its_directory_first`, `core/tests/web_ask.rs::an_upload_prompt_completes_files_as_find_file_does` |
| R106 | `core/tests/picks.rs::a_prompt_that_completes_paths_is_a_file_prompt`, `core/tests/web_ask.rs::an_upload_prompt_completes_files_as_find_file_does`, `core/tests/picker_actions.rs::a_file_is_deleted_after_a_yes_and_renamed_with_its_buffer` |
| R33 | `core/src/list_rows.rs::tests::limits_parse_and_give_rows` |
| R34 | `core/tests/pickers.rs::typing_kills_the_running_search_and_starts_the_next_after_the_debounce`, `core/tests/pickers.rs::only_the_best_candidates_are_handed_to_the_minibuffer`, `core/tests/pickers.rs::a_slow_rg_does_not_hold_up_the_editor` |
| R35 | `core/tests/pickers.rs::moving_through_matches_previews_them_and_leaving_restores_what_was_shown`, `core/tests/pickers.rs::a_preview_leaves_no_window_configuration_behind`, `core/tests/pickers.rs::a_match_in_a_file_too_large_to_preview_is_still_opened`, `core/tests/picker_actions.rs::the_file_finder_previews_the_selected_file_and_leaving_puts_it_back`, `core/tests/packages.rs::find_file_previews_a_directory_as_its_package_lists_it` |
| R40 | `tests/integration/tests/lisp_prompts.rs::a_prompt_returns_its_answer_and_input_never_waits_for_it`, `tests/integration/tests/lisp_prompts.rs::c_g_at_a_lisp_prompt_is_quit_which_condition_case_catches`, `lisp/runtime/tests/minibuffer-test.rkt::"a read parks the command, others run meanwhile, and the answer returns to it"`, `lisp/runtime/tests/minibuffer-test.rkt::"leaving the prompt is quit: the command ends with it, or catches it"` |
| R41 | `lisp/runtime/tests/minibuffer-test.rkt::"a pure command may not ask, nor may code outside a command, and one prompt is open at a time"` |
| R42 | `tests/integration/tests/lisp_prompts.rs::y_or_n_p_yes_or_no_p_and_read_number`, `lisp/runtime/tests/minibuffer-test.rkt::"candidates, a match required and y-or-n go on the wire as given"` |
| R44 | `core/tests/special_and_yank.rs::a_file_read_completes_paths_answers_absolute_ones_and_asks_again_without_a_match`, `lisp/runtime/tests/minibuffer-test.rkt::"read-passwd's, read-file-name's and read-char's kinds and fields go on the wire"` |
| R45 | `core/tests/special_and_yank.rs::a_char_read_answers_with_the_first_character_typed` |
| R47 | `lisp/runtime/tests/minibuffer-test.rkt::"a hook function asks: it parks, others run, and the rest of the hook runs after"`, `lisp/runtime/tests/minibuffer-test.rkt::"leaving a hook's prompt is quit, which ends that function only"`, `lisp/runtime/tests/minibuffer-test.rkt::"code run with client-run-waiting! (the init files) asks and goes on after the answer"` |
| R50, R51, R52 | edom-marginalia's files_show_permissions_size_and_age, edom-marginalia's commands_show_keys_effect_docstring_and_a_modes_state, edom-marginalia's m_a_cycles_detailed_brief_and_none, edom-marginalia's disabled_no_prompt_shows_annotations_and_nothing_breaks, edom-marginalia's a_large_prompt_annotates_only_what_it_shows, edom-marginalia's a_candidates_own_annotation_shows_when_no_annotator_answers |
| R60, R61 | `core/tests/picker_actions.rs::search_results_are_exported_to_a_buffer_where_ret_goes_to_each`, `core/tests/picker_actions.rs::c_c_c_e_exports_a_files_prompt_as_it_shows_it_and_ret_visits_a_file`, `core/tests/picker_actions.rs::other_lists_export_too_and_ret_runs_the_prompts_action`, `core/tests/picker_actions.rs::g_r_runs_an_exported_search_again` |
| R62 | `core/tests/picker_actions.rs::the_actions_are_keys_after_c_dot_in_the_minibuffer`, `core/tests/picker_actions.rs::a_file_is_copied_or_opened_in_another_window`, `core/tests/picker_actions.rs::a_buffer_is_killed_from_the_buffer_switcher`, `core/tests/picker_actions.rs::a_file_is_deleted_after_a_yes_and_renamed_with_its_buffer`, `core/tests/picker_actions.rs::a_project_file_can_be_opened_in_another_window` |
| R63, R64, R65 | edom-wgrep's edits_in_two_files_are_written_back_one_undo_step_per_file, edom-wgrep's a_line_changed_since_the_export_is_skipped_marked_and_reported, edom-wgrep's abort_restores_the_exported_text, edom-wgrep's prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says, edom-wgrep's disabled_the_export_is_a_read_only_list |
| R70 | edom-marginalia's m_x_lists_every_command_with_its_effect_and_keys_and_runs_the_chosen_one, `core/tests/minibuffer.rs::m_x_passes_its_prefix_argument_on`, `core/tests/minibuffer.rs::a_lisp_command_chosen_with_m_x_is_handed_back_as_a_remote_invocation`, the distribution's m_x_runs_a_lisp_command_as_one_undo_step |
| R71 | `core/tests/minibuffer.rs::savehist_mode_keeps_the_histories_across_runs`, `core/src/savehist.rs::tests::the_file_reads_back_what_was_written` |
| R72 | `lisp/control/tests/control-test.rkt::"read-passwd, read-file-name, read-directory-name, read-char and read-buffer (decision 0094)"` |
| (picks file) | `core/tests/picks.rs::the_picks_file_is_read_back_and_a_run_without_one_writes_nothing`, `core/src/picks.rs::tests::the_file_reads_back_what_was_written` |

Rules no test checks yet:

- R6 (a principal accepting another's prompt) is covered by the remote-control tests only
  in part.
- R16 (matching in parts gives the same order as one thread).
- R26's refusal of Lisp batches into an owner-only prompt and of a key-less
  `exit-minibuffer` (the trust and grants tests exercise the questions, not this refusal
  directly).
- R43's blanking of the log's record (only "no history" is checked).
- R46 is the runtime's; R47's watcher failure.

### Rules added in the hardening pass

| Rule | Test |
|---|---|
| R76 | `core/tests/editor.rs::keys_typed_as_a_security_question_appears_do_not_answer_it` (owner-only questions), `core/tests/editor.rs::a_prompt_the_owner_did_not_open_ignores_keys_typed_as_it_appears` (a prompt opened outside the owner's key) |
| R77 | `core/tests/editor.rs::a_prompt_the_owner_did_not_open_ignores_keys_typed_as_it_appears` (the pending keys; the first key's lookup in the prompt's layers unchecked) |
| R85 | `tests/integration/tests/remote_control.rs::a_client_does_not_type_into_the_owners_prompt`, `core/tests/principals.rs::only_the_principal_that_opened_a_prompt_accepts_it_and_its_action_runs_as_that_one`, `core/tests/principals.rs::a_guarded_package_changes_none_of_a_prompt_it_did_not_open` |
| R86 | `core/tests/principals.rs::a_secret_being_typed_is_read_by_nobody` (Lisp queries), `core/tests/principals.rs::a_secret_being_typed_never_becomes_a_kill` (the kill ring and the pasteboard) |
| R74 | `lisp-host/tests/fake_peer.rs::a_prompt_the_runtime_opened_goes_when_the_runtime_dies` |
| R78 | `core/tests/special_and_yank.rs::a_lisp_prompt_is_bounded_and_its_text_cleaned` (the count and the prompt's cut; candidates' and annotations' cuts by reading) |
| R79 | `core/tests/special_and_yank.rs::a_lisp_prompt_is_bounded_and_its_text_cleaned` (the prompt text; annotations are cleaned the same way; candidates keep their text, which is the answer, and are not cleaned for drawing yet) |
| R81 | `core/tests/special_and_yank.rs::the_input_is_at_most_64_kib_and_a_long_answer_kept_in_no_history` (edits through `Editor::edit`; a Lisp batch on the minibuffer is not bounded); `core/tests/principals.rs::a_mixed_batch_puts_no_more_than_64_kib_in_the_minibuffer` (a mixed batch) |
| R88 | `core/tests/principals.rs::a_prompt_another_principal_opens_says_whose_it_is` |
| R90 | `core/tests/principals.rs::a_secrets_length_and_timing_reach_nobody` |
| R94 | `core/tests/principals.rs::the_undo_visualizer_draws_no_secret` |
| R95 | `core/tests/principals.rs::a_mixed_batch_puts_no_more_than_64_kib_in_the_minibuffer` |
| R82 | `core/tests/special_and_yank.rs::the_input_is_at_most_64_kib_and_a_long_answer_kept_in_no_history` (the answer's bound; the 200 histories by reading) |
| R77 | `core/tests/editor.rs::a_prompt_opening_ends_the_keys_pending` |
| R87 | `core/tests/minibuffer.rs::m_ret_with_a_required_match_takes_a_candidates_full_form` |

Untested (11): R73, R74, R75, R78, R79, R80, R81, R82, R83, R84.

### Rules added in the second hardening pass (2026-11-21)

| Rule | Test |
|---|---|
| R89 | `core/tests/principals.rs::a_secret_being_typed_is_read_by_nobody` (sink 3, Lisp queries), `core/tests/principals.rs::a_secret_being_typed_never_becomes_a_kill` (sink 1, Emacs kills), `core/tests/special_and_yank.rs::a_secret_read_keeps_no_history` (sink 2) |

Untested: R89 (sinks 3's visualizer and summaries, 4 to 9), R92. (R88, R90, R91, R93,
R94 and R95 were listed untested here; their tests since are under the third pass below.)

### Rules added in the third hardening pass (2026-11-22)

| Rule | Test |
|---|---|
| R96 | `shell/src/app.rs::tests::a_key_typed_in_another_frames_window_is_dropped_while_a_prompt_holds_the_keyboard` (the drop; the raise unchecked) |
| R97 | `core/tests/accessibility.rs::a_secret_prompt_exposes_its_question_and_never_its_input` (the accessibility part only; secure event input: `shell/src/app.rs::tests::secure_input_is_wanted_only_while_a_secret_prompt_has_the_keyboard`, the system call unchecked) |
| R98 | `core/src/matching.rs::tests::a_composed_input_matches_a_decomposed_name` (the prompts); `core/src/pickers/worker.rs::tests::the_pickers_match_in_one_normalisation_form` (the pickers) |
| R99 | `core/tests/clipboard.rs::a_pasted_secret_is_kept_in_no_prompt_history` (history, the `:` register; the picks and `/` share the flag, untested apart) |
| R100 | `lisp-host/src/host.rs::principal_tests::a_principals_m_x_picks_nothing_into_the_owners_lists` (through the host) |
| R101 | `core/tests/picker_actions.rs::an_exported_line_of_anothers_prompt_runs_its_action_for_the_opener` |

The second pass's rules tested since (security round 3): R88
(`core/tests/principals.rs::a_prompt_another_principal_opens_says_whose_it_is`), R90
(`core/tests/principals.rs::a_secrets_length_and_timing_reach_nobody`), R91 in part
(`core/tests/principals.rs::a_guarded_package_changes_none_of_a_prompt_it_did_not_open`:
five prompt commands and a batch; `self-insert-command` and the rest of `EDITS_ONLY`
unchecked), R93 (edom-jinx's a_secret_being_typed_goes_to_no_checker,
jinx only), R94 (`core/tests/principals.rs::the_undo_visualizer_draws_no_secret`), R95
(`core/tests/principals.rs::a_mixed_batch_puts_no_more_than_64_kib_in_the_minibuffer`).

### Regressions

- A remote client typed into the owner's open prompt (a13b804a, SEC-0104): R85.
- Keys typed as a question only the owner answers appeared answered it (b9680c86,
  SEC-0086): spec/keymaps.md R31; other prompts opened by hooks and timers: R76.
- `M-RET` in a file prompt requiring a match refused a path given as typed, and its key
  reported another command (f8b83287, 549fa2c5): R21, R87.
- A secret prompt kept a history when `history` came before `secret` (fcf6f997): R30, R43.
- A secret prompt used the origin's input method (06a06885, SEC-0107): R43.

### Tests to tag

These tests check a rule of this file but carry no `spec: input/minibuffer#Rn` comment (test file: test (rules)):

- `core/src/list_rows.rs`: `limits_parse_and_give_rows` (R33).
- `core/src/matching.rs`: `flex_matches_characters_in_order_anywhere` (R11), `exact_prefix_and_orderless_matches_rank_above_flex_ones` (R12, R13), `runs_and_word_starts_score_higher_and_gaps_cost` (R12, R13), `shorter_candidates_win_ties` (R12, R13), `use_comes_after_the_tier_and_before_the_score` (R12, R13), `a_list_in_source_order_keeps_it_within_a_tier` (R12, R13).
- `core/src/minibuffer.rs`: `components_match_in_any_order_ignoring_case` (R11), `components_match_as_word_prefixes_and_initialisms` (R11), `matching_handles_non_ascii_text` (R11), `exact_matches_rank_first_then_prefixes_then_the_rest_by_score` (R12, R13), `selection_wraps_and_includes_the_input_only_when_any_input_is_acceptable` (R14, R15).
- `core/src/picks.rs`: `the_most_recent_come_first_however_often_the_others_were_picked` (R32), `old_picks_are_forgotten` (R32), `a_list_keeps_at_most_its_share` (R32), `the_file_reads_back_what_was_written` ((picks file)).
- `core/tests/evil_ex.rs`: `rret_runs_what_is_typed_not_the_first_completion` (R20).
- the distribution's tests/key_table.rs: the distribution's del_in_a_file_prompt_goes_up_a_directory (R24), the distribution's del_elsewhere_deletes_a_character_and_m_del_a_word (R24).
- `core/tests/minibuffer.rs`: `a_prompt_inside_a_prompt_is_rejected_with_a_message` (R1), `the_minibuffer_is_a_text_node_that_a_prompt_makes_current` (R2), `the_minibuffer_layers_are_on_only_while_it_prompts` (R2), `with_evil_the_prompt_starts_in_insert_state_and_escape_aborts_from_normal_state` (R2), `minibuffer_edits_are_logged_but_never_in_the_buffers_undo_history` (R3), `an_edit_below_an_open_prompt_joins_the_buffers_history` (R3), `evil_u_after_a_prompt_undoes_the_buffer_not_the_prompt` (R3), `closing_a_prompt_restores_the_buffer_and_the_evil_state` (R4), `a_command_chosen_from_insert_state_joins_the_visit_to_insert_state` (R4), `a_prompt_can_name_the_command_that_receives_the_answer` (R5), `a_prompt_closure_can_fail_edit_or_open_the_next_prompt` (R5), `typing_filters_and_ranks_the_candidates` (R12, R13), `non_ascii_input_filters_and_is_returned_intact` (R12, R13), `selection_moves_with_the_emacs_keys_and_wraps` (R14, R15), `j_and_k_move_the_selection_in_evil_normal_state` (R14, R15), `a_required_match_rejects_input_that_matches_nothing` (R20), `a_prompt_without_candidates_reads_any_string` (R20), `escape_and_c_g_abort_without_evil` (R22), `tab_completes_the_input_to_the_selected_candidate` (R23), `the_minibuffer_commands_fail_outside_a_prompt` (R25), edom-marginalia's m_x_lists_every_command_with_its_effect_and_keys_and_runs_the_chosen_one (R70), `m_x_passes_its_prefix_argument_on` (R70), `a_lisp_command_chosen_with_m_x_is_handed_back_as_a_remote_invocation` (R70).
- `core/tests/picker_actions.rs`: `the_file_finder_previews_the_selected_file_and_leaving_puts_it_back` (R35), `search_results_are_exported_to_a_buffer_where_ret_goes_to_each` (R60, R61), `c_c_c_e_exports_a_files_prompt_as_it_shows_it_and_ret_visits_a_file` (R60, R61), `other_lists_export_too_and_ret_runs_the_prompts_action` (R60, R61), `g_r_runs_an_exported_search_again` (R60, R61), `the_actions_are_keys_after_c_dot_in_the_minibuffer` (R62), `a_file_is_copied_or_opened_in_another_window` (R62), `a_buffer_is_killed_from_the_buffer_switcher` (R62), `a_file_is_deleted_after_a_yes_and_renamed_with_its_buffer` (R62), `a_project_file_can_be_opened_in_another_window` (R62).
- `core/tests/pickers.rs`: `typing_kills_the_running_search_and_starts_the_next_after_the_debounce` (R34), `only_the_best_candidates_are_handed_to_the_minibuffer` (R34), `a_slow_rg_does_not_hold_up_the_editor` (R34), `moving_through_matches_previews_them_and_leaving_restores_what_was_shown` (R35), `a_preview_leaves_no_window_configuration_behind` (R35), `a_match_in_a_file_too_large_to_preview_is_still_opened` (R35).
- `core/tests/picks.rs`: `a_prompt_that_opts_in_offers_its_picks_first` (R32), `m_x_offers_the_commands_run_last_first` (R32), `the_picks_file_is_read_back_and_a_run_without_one_writes_nothing` ((picks file)).
- `core/tests/special_and_yank.rs`: `a_secret_read_keeps_no_history` (R30, R43), `a_file_read_completes_paths_answers_absolute_ones_and_asks_again_without_a_match` (R44), `a_char_read_answers_with_the_first_character_typed` (R45).
- `lisp/runtime/tests/minibuffer-test.rkt`: `"a read parks the command, others run meanwhile, and the answer returns to it"` (R40), `"leaving the prompt is quit: the command ends with it, or catches it"` (R40), `"a pure command may not ask, nor may code outside a command, and one prompt is open at a time"` (R41), `"candidates, a match required and y-or-n go on the wire as given"` (R42), `"read-passwd's, read-file-name's and read-char's kinds and fields go on the wire"` (R44), `"a hook function asks: it parks, others run, and the rest of the hook runs after"` (R47), `"leaving a hook's prompt is quit, which ends that function only"` (R47), `"code run with client-run-waiting! (the init files) asks and goes on after the answer"` (R47).
- edom-marginalia's tests/marginalia.rs: edom-marginalia's files_show_permissions_size_and_age (R50, R51, R52), edom-marginalia's commands_show_keys_effect_docstring_and_a_modes_state (R50, R51, R52), edom-marginalia's m_a_cycles_detailed_brief_and_none (R50, R51, R52), edom-marginalia's disabled_no_prompt_shows_annotations_and_nothing_breaks (R50, R51, R52), edom-marginalia's a_large_prompt_annotates_only_what_it_shows (R50, R51, R52).
- edom-wgrep's tests/wgrep.rs: edom-wgrep's edits_in_two_files_are_written_back_one_undo_step_per_file (R63, R64, R65), edom-wgrep's a_line_changed_since_the_export_is_skipped_marked_and_reported (R63, R64, R65), edom-wgrep's abort_restores_the_exported_text (R63, R64, R65), edom-wgrep's prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says (R63, R64, R65), edom-wgrep's disabled_the_export_is_a_read_only_list (R63, R64, R65).
- `tests/integration/tests/lisp_prompts.rs`: `a_prompt_returns_its_answer_and_input_never_waits_for_it` (R40), `c_g_at_a_lisp_prompt_is_quit_which_condition_case_catches` (R40), `y_or_n_p_yes_or_no_p_and_read_number` (R42).
- `tests/integration/tests/minibuffer.rs`: the distribution's m_x_runs_a_lisp_command_as_one_undo_step (R70).

## 10. Divergences

- **The pending keys survive a prompt opening (R77)** Resolved: spec/keymaps.md's (R84).
- **A Lisp prompt outliving its runtime (R74)** Resolved: the host calls
  `Editor::lisp_runtime_gone` when the connection ends, which withdraws it.
- **Bounds on candidates, their text, annotations, the prompt text and the input (R78,
  R81)** Resolved: `lisp_read` refuses more than 100000 candidates and cuts texts; `Editor::edit`
  refuses an edit that takes the minibuffer's input past 64 KiB (a Lisp batch through
  `apply_batch` is not held to it).
- **Cleaning (R79)** In part: the prompt text and annotations from Lisp are cleaned when
  stored (`shown_text`); candidates are not, since their text is the answer and the
  renderer does not clean what it draws.
- **Histories (R82)** Resolved: an answer longer than 4096 characters is kept in no history,
  and past 200 histories the least recently added to goes.
- **Resolved (security round 3, SEC-0137):** a prompt another principal opens shows `[NAME] ` before its text and keeps a history of its own (`prompt`, `lisp_read`; tested by `core/tests/principals.rs::a_prompt_another_principal_opens_says_whose_it_is`). As first found: **Prompts opened for a guarded package are not labelled and share the owner's histories
  (R83, R84).** `opened_by` (`core/src/minibuffer.rs:777`) is recorded but not shown, and
  `read-from-minibuffer`'s `history` names any history.
- **R16** Resolved: the rule now says 16384, as the code splits.
- **Resolved (security round 2): only owner-only questions ignored keys typed ahead (R76),
  and the pending keys survived a prompt opening (R77).** A prompt that opens while
  `Editor::set_owner_key_effect` is off (not a key's command, the Lisp command it invoked,
  or a prompt it answered going on) ignores keys for the delay; opening any prompt clears
  the pending keys and describe-key's reading.
- **Resolved (security round 2): a kill in a secret prompt reaches the kill ring and the
  pasteboard (R86)**: see spec/emacs-editing.md (R90 there).

### Found in the second hardening pass (2026-11-21)

- **Reopened: another principal changes the owner's ordinary prompt (R85, R91).** Resolved (security round 3, SEC-0133), reproduced: a principal other than the owner runs none of `ACTS_ON_PROMPT` (the prompt's candidates, completion, history and quitting) and no command in a prompt it did not open, and its batches change no such prompt (`refuse_owner_prompt_edit`). Tested: `core/tests/principals.rs::a_guarded_package_changes_none_of_a_prompt_it_did_not_open`. As first found: The first
  pass listed R85 as tested, but its tests check remote control's `keys` and the refusal to
  *accept*; nothing refuses the rest. `refuse_owner_prompt_edit`
  (`core/src/minibuffer.rs:73`) returns at once unless the prompt is owner-only, so a
  guarded package's Lisp batch rewrites the input of the owner's `M-x` or file prompt; and
  `run_command_for_invoke`'s minibuffer check (`core/src/editor.rs:1692`) is also only for
  owner-only prompts, while `EDITS_ONLY` (`core/src/principal.rs:180` to `186`) lets a
  guarded principal run `minibuffer-next-candidate`, `previous-history-element`,
  `minibuffer-complete`, `minibuffer-keyboard-quit` and `self-insert-command` in it. The
  owner's next `RET` then accepts what the package chose, and the action runs as the owner
  (R25 of spec/security/principals.md).
- **Reopened: R81's bound is bypassed by a mixed batch.** Resolved (security round 3, SEC-0137), reproduced: a mixed batch that would leave more than 64 KiB in the minibuffer is rolled back (`apply_batch`). Tested: `core/tests/principals.rs::a_mixed_batch_puts_no_more_than_64_kib_in_the_minibuffer`. As first found: The earlier "Resolved" said so in
  passing; it is still open: a batch with any tree operation applies its text operations
  through `apply_one` (`core/src/batch.rs:406` to `418`), not `Editor::edit`, so the 64 KiB
  check (`core/src/editor.rs:2780`) never sees them (R95).
- **A guarded package's password prompt is unlabelled and unlimited (R88).** Resolved (security round 3, SEC-0137), reproduced: `lisp_read` of kind `secret` for a principal other than the owner labels it `[NAME]` and counts it against the principal's 5 prompts in 10 s; the owner's own owner-only questions stay uncounted (principals D20). Tested: `core/tests/principals.rs::a_prompt_another_principal_opens_says_whose_it_is`. As first found: `prompt`
  rate-limits only prompts that are not owner-only (`core/src/minibuffer.rs:747` to
  `749`), and records no opener for an owner-only one (`core/src/minibuffer.rs:835`),
  which is what R83's label and R84's history would be keyed on; `read-from-minibuffer`
  with kind `secret` is owner-only (`core/src/lisp_read.rs:220`; `Prompt::secret`,
  `core/src/minibuffer.rs:355`). So a guarded package
  can open as many `Password: ` prompts as it likes, indistinguishable from edom's own,
  and receive the answer.
- **A secret's length and keystroke timing are readable (R90).** Resolved (security round 3, SEC-0137), reproduced: on a concealed buffer `point`, `point-max`, `rev`, `region` and the position queries are refused, the remote-control buffer view gives no point or length, and no change summary is queued for it. Tested: `core/tests/principals.rs::a_secrets_length_and_timing_reach_nobody`. As first found: The concealed buffer's
  allow-list answers `point`, `point-max` and `rev` to every caller
  (`core/src/editor.rs:3052` to `3054`; spec/security/principals.md#R28 says they MUST be
  answered, which this rule overrides for principals other than the owner), and change
  summaries are queued for it (`core/src/batch.rs:578`, settings R78's divergence). A
  guarded package's 10 ms timer polling `point-max` sees each key as it is typed.
- **The undo visualizer draws a secret (R94).** Resolved (security round 3, SEC-0137), reproduced: `viz_draw` draws a concealed buffer's inserted and deleted text as bullets. Tested: `core/tests/principals.rs::the_undo_visualizer_draws_no_secret`. As first found: `viz_draw` writes each step's inserted and
  deleted text (`core/src/undo_viz.rs:266` to `270`) with no check of concealment; opened
  from a password prompt (`C-x u`, or `u`'s visualizer in evil) it shows the typed password
  in `*undo-tree*`, a buffer every query reads, and keeps it there after the prompt closes
  until it is redrawn.
- **jinx-mode can check a secret (R93).** Resolved (security round 3, SEC-0137), reproduced: jinx's poll skips a concealed buffer and `jinx-correct` and `jinx-next` refuse one (`Spelling is not checked in a secret`). Tested: `packages/jinx/tests/jinx.rs::a_secret_being_typed_goes_to_no_checker`. As first found: jinx keeps an explicit on/off per buffer id
  (`packages/jinx/src/lib.rs:655` to `661`), and the minibuffer is one buffer reused by
  every prompt: once `jinx-mode` is turned on in it (by the owner, or by Lisp from a hook),
  every later prompt's input, a password's included, is read by the checker. No code
  checks concealment there (by reading; no test).
- **The histories file's entries are not bounded on reading (R92).**
  `minibuffer_merge_histories` (`core/src/minibuffer.rs:1010` to `1023`) keeps 100 entries
  per history but neither drops entries over 4096 characters nor holds the number of
  histories to 200; the file's 16 MiB limit is the only bound.

### Found in the third hardening pass (2026-11-22)

- **Keys from another window answer the prompt (R96).** Resolved with keymaps R101 (fourth round). As found: spec/input/keymaps.md's R101
  divergence (`shell/src/app.rs:1839-1858`, `core/src/frame.rs:267-271`).
- **No Secure Event Input for secrets (R97).** Resolved with spec/shell/app.md D36 (fourth round). As found: Nothing in the workspace calls
  `EnableSecureEventInput` (`shell/src`, `webview/src/mac.rs`); the keys of `read-passwd`,
  and of the passphrase prompts packages open through it, reach every event tap while they
  are typed. edom exposes no accessibility tree today (so nothing reaches VoiceOver, and
  nothing concealed leaks there either). Found by reading.
- **Matching does not normalise (R98).** Resolved (fourth round): `fold` lowers case and then composes to NFC (`edom_core::nfc`, through `icu_normalizer`, the owner's approval of 2026-11-22), for candidates and input alike; the answer stays the candidate's text. As found: `fold` (`core/src/matching.rs:45-47`) is
  `to_lowercase` alone, and nothing in `core/src` normalises Unicode; a decomposed file name
  does not match its composed spelling. Found by reading.
- **R92's divergence, rechecked:** still open; `minibuffer_merge_histories` is now
  `core/src/minibuffer.rs:1042-1055` (keeps 100 per history, no 4096-character or
  200-history bound).
- **Rechecked:** R85/R91's fix is there (`refuse_owner_prompt_edit`,
  `core/src/minibuffer.rs:68-84`, refuses any principal but the prompt's opener).

### Fourth pass (2026-11-22)

- **Matching does not normalise in the pickers (R98): reopened in part.** Resolved (round 5, 2026-11-22): the worker's `fold` and its input are `matching::fold`'s, lowered and composed. As found: `fold` in
  `core/src/matching.rs:47-53` is in NFC, and so are the prompts that rank through it, but
  the pickers' worker matches with its own fold, case only
  (`core/src/pickers/worker.rs:176-179`), and its input is lowered without
  normalising (`Matches::new`, `core/src/pickers/worker.rs:926`); only its ranked lists go
  through `Matcher::new`, and even they match the item's case-only fold
  (`matched_text`, `:156-161`). So `find-file`'s project files, `consult-line` and a
  ripgrep search's results still miss `café` typed for a name stored as `cafe` and U+0301,
  and a candidate decomposed matches no composed input. Found by reading.

### Eighth hardening pass (2026-11-24)

- **D-M1. A password put into an ordinary prompt is kept in its history (R99; medium).**
  Resolved (round 8, 2026-11-24): a prompt keeps how many marked pasteboard items had
  been put when it opened (`kills_secret_puts`); an answer accepted after another was put
  goes to no history (so not to `savehist-mode`'s file), no pick and no picker's resume,
  and while its action runs `accepted_pasted_secret` keeps it from the last search and
  the `:` register. A recorded macro holds the keys (`C-y`), not the text. As found:
  Round 7 kept a marked item out of what `.` reads (spec/input/evil.md#R139), but only for
  insert state: `insert_register` leaves the prompt alone (`!in_prompt`,
  `core/src/evil/commands.rs:1089`, :1116), and `minibuffer_accept`
  (`core/src/minibuffer.rs:1371-1395`) adds every answer of up to `HISTORY_ANSWER_MAX`
  characters to the prompt's history and hands it to the picks (`picker_accepting`), with no
  look at where its text came from. A password pasted by mistake into a prompt that is not
  secret (a package's `read-string "Password: "`, the `/` or `:` line) is then walked by
  `M-p`, written in plain text to the `minibuffer-history` file when `savehist-mode` is on
  (`core/src/savehist.rs`), kept as the last search or ex line, and shown by `:registers`
  (`/` and `:`). Found by reading.

### Ninth hardening pass (2026-11-24)

D-M1 was checked against the code and holds: the prompt keeps `secret_puts` from when it
opened (`core/src/minibuffer.rs:930`), `minibuffer_accept` compares it before the picks,
the history and the picked list (:1389-1437), `run_search` keeps no last search while
`accepted_pasted_secret` is set (`core/src/search.rs:207-212`), `evil_note_ex_line` no `:`
line (`core/src/evil/registers.rs:672-679`), and `finish_prompt` clears the flag after the
action (`core/src/editor.rs:2067`). A macro being recorded keeps the chosen candidate as
text (`kmacro_note_chosen`, called before the check, :1385-1387), which is a candidate's
text and not the pasted input. The test puts the marked item through `clipboard_arrived`,
the call the shell makes, so it reaches the editor's side of the pasteboard; the shell's
reading of the concealed type is spec/shell/app.md's.

- **D-M2. A principal's answers are picked into the owner's lists (R100; low).**
  `minibuffer_accept` records a pick in the prompt's `sorted_by_use` list whoever opened
  it (`core/src/minibuffer.rs:1430-1440`), and `record_pick` writes the picks file
  (`core/src/picks.rs:383-394`); the list's name is the command's (`prompt_for_command`'s
  `list`, :1630-1643), not prefixed by the opener as the history's is (:889-894). A guarded
  package may run `execute-extended-command` (it is among `EDITS_ONLY`'s dispatchers,
  `core/src/principal.rs:172`) and accept its own `M-x` prompt: each accept moves a command
  up the owner's `M-x` for good, and the order its own prompt shows is the owner's (the
  commands he uses most first), which it reads from the candidates it is offered. No
  secret is reached. Found by reading.
- **D-M3. The prompt principal tests do not cross the host (R85, R86, R88, R89, R90;
  test does not cross the boundary).** `core/tests/principals.rs`'s
  `a_guarded_package_changes_none_of_a_prompt_it_did_not_open`,
  `only_the_principal_that_opened_a_prompt_accepts_it_and_its_action_runs_as_that_one`,
  `a_prompt_another_principal_opens_says_whose_it_is`, `a_secret_being_typed_is_read_by_nobody`
  and `a_secrets_length_and_timing_reach_nobody` call the core with the principal named
  (`run_command_for_invoke_by`, `with_principal`, the `query` helper with a caller). A
  `read-from-minibuffer` from the sandbox outside an invoke, or a `query` with no live
  invoke, is where the eighth pass found the host answering as the owner
  (spec/security/principals.md D23); no test of these rules sends one. Found by reading.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D-M2** Resolved: a prompt another principal opened keeps no `sorted_by_use` list: it
  records no pick and is not ordered by the owner's.
- **D-M3** Resolved in part: R85, R86, R88 and R89 have tests through the host
  (`lisp-host/src/boundary_tests.rs::a_guarded_package_answers_only_its_own_prompts`,
  `::an_owner_only_or_secret_prompt_takes_nothing_from_a_guarded_package`), and a hook's
  prompt says whose it is (`lisp-host/src/host.rs::principal_tests::in_the_owners_runtime_only_a_proven_request_is_the_owners`).
  Still to do through the boundary: R90.
- R99 also covers the browsing history: a page a prompt's answer opened that held a marked
  pasteboard item is not recorded (`core/tests/history.rs::a_url_with_a_pasted_password_is_not_kept_in_the_history`).

### Tenth pass (2026-11-24)

- **D-M4. An exported prompt of another principal's runs its action as the owner (R101,
  R86; low).** `embark_export` keeps the open prompt's action for a list of plain
  candidates (`ExportKind::Candidates(action)`, `core/src/pickers/embark.rs:331-334`), and
  `export_goto` hands it back as an accepted prompt with `accepted_opener = None`, "its
  candidates are the owner's" (`:495-500`); `finish_prompt` then runs it with no principal
  (`core/src/editor.rs:2085-2100`). The opener's check of R86 is skipped. The actions a
  guarded package's prompt can carry are those of the commands it may run that prompt
  (`query-replace`, `replace-string`, `search-forward` with no argument, `zap-to-char`;
  its own `read-from-minibuffer`, whose action answers its own request): run as the owner,
  an edit lands in a buffer that takes only the owner's edits
  (spec/security/principals.md R44, R51) on the owner's RET in a list the package filled.
  It needs the owner to export the package's prompt and pick a line, so it is an owner's act
  on text another chose. Found by reading.
- **Rechecked, holds:** R58's preview (`preview_buffer` reads a file not yet open only under
  the opener's own file grant, `core/src/pickers/mod.rs:874-879`,
  `prompt_opener_may_read` at `core/src/principal.rs:560-567`) covers every place a
  preview reads: `Category::Files`, a picker's file and match targets, and a bookmark's
  place (`:783-790`), which goes through the same `preview_buffer`. A file already open in
  the workspace is shown without the check, which reads nothing the opener could not read
  with `buffer-substring`. The theme preview (`core/src/theme/mod.rs:516-534`) belongs to
  `load-theme`, which no other principal may run. Annotations (marginalia's file metadata,
  setting values, bookmarks' places, `packages/marginalia/src/lib.rs:131-227`) are drawn in
  the engine's chrome (`engine/src/chrome.rs:399-515`), which no query reads; the opener
  learns nothing from them. A prompt's action runs as its opener, whoever's key accepted it
  (`core/src/editor.rs:2085-2100`); a Lisp prompt opened outside an invoke is the
  package's it names, else `(unknown)`'s (`lisp-host/src/host.rs:2331-2334`).

### Round 10 (2026-11-25)

- **D-M4** Resolved: an export of plain candidates keeps the prompt's opener with its
  action (`ExportKind::Candidates`), and RET on a line accepts it for that opener. Tested
  by R101's test.
