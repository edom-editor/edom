# Decisions: Agda

Same format as `../decisions.md`. Step 4 of the plan in `../../notes/package-survey.md`; row 8 of
`../../notes/porting.md`. agda2-mode (Agda 2.9.0's `emacs-mode/`, found with `agda --emacs-mode
locate`) is a reference for behaviour only (decision 0018): nothing of it is copied. The
owner's configuration (`~/.emacs.d/agda-setup.el`, surveyed 2026-11-15):
agda2-mode loaded on demand for `.agda` and `.lagda`; evil's `gd` in normal state bound to
agda2-goto-definition-keyboard (after setting a jump); the `*Agda information*` buffer shown to
the right, 80 columns wide, reusing a window that shows it; agda2-mode's faces remapped onto
font-lock's on every theme change; the Agda input method also in agent-review's composer.

## AGDA-0001 A native front end over `--interaction-json`, in the core

- **Date:** 2026-11-15
- **Context:** `packages.md` puts the commands in the control Lisp, but Agda's replies are
  JSON, highlighting can be megabytes, and the rest (ranges, windows, the renderer's faces) is
  the core's. The task asked for a native front end.
- **Decision:** `core/src/agda/`. One `agda --interaction-json` per editor, started by the
  first command that needs it with `Editor::start_process_to` (principal `Core("agda")`, the
  file's directory as `dir`, so direnv's environment of that project applies). Commands are
  `IOTCM "file" <NonInteractive|None> Direct (<command>)` lines, the same command language
  agda2-mode sends; highlighting is asked for `Direct` (inline), not through temporary files.
  One command runs at a time, as in agda2-mode ("Agda is busy..."); Agda prints `JSON> ` when
  ready, and a command is done when one more prompt than commands sent before it has been
  seen. Follow-ups (the load after a case split, the gives after solve-all) wait in a queue.
- **Alternatives:** the Lisp holding the commands (a protocol for ranges, windows and faces
  first, for nothing gained); `--interaction` (Lisp forms to read).

## AGDA-0002 A process's events on a channel of its own

- **Date:** 2026-11-15
- **Context:** `start_process` delivers into the inbox the Lisp host empties, and the host
  drops events of processes it did not start; JSON should be parsed off the editor's thread.
- **Decision:** `Editor::start_process_to(command, principal, Sender<ProcessEvent>)`: the
  reader threads send to the channel instead of the inbox (no hold-back: its reader keeps up);
  the exit too. The Agda reader thread splits lines, parses them with serde_json into
  `Response`s and builds the information texts, then wakes the editor; `poll_background`
  applies them. `process_forget` drops the process once its exit is seen.
- **Dependency:** `serde_json` 1.0 as a direct dependency of `edom-core` (approved; already in
  `Cargo.lock`). Adding it broke two `assert_eq!(.., vec![])` in `core/tests/windows.rs`
  (serde_json's `PartialEq<Value> for u64` makes the element type ambiguous); written as
  `is_empty()` now.

## AGDA-0003 Goals are found in the text and kept as ranges

- **Date:** 2026-11-15
- **Decision:** after each `InteractionPoints` reply the buffer's holes are found as agda2-mode
  finds them (`goals.rs`: `{! !}` and a `?` standing alone, outside comments, strings and the
  prose of literate files) and paired in order with the goal numbers; each `?` becomes
  `{!!}` (one transaction). Goals are ranges (owner `agda-goal`, face `agda-goal`, value the
  number) with the number as the range's `after` text, a new field of `TextRange` that the
  renderer draws after the range without it being in the buffer (an overlay's after-string).
  Agda's own ranges for the points are not used: after a give or refine they describe the
  file as Agda last read it. After a case split the points of that reply are skipped; the
  load that follows numbers them.
- **Commands:** give (`paren`/`str` results), refine, elaborate-give, auto (`Cmd_autoOne`,
  `Cmd_autoAll` outside a goal), case split (function clauses replace the clause's line at its
  indentation; extended lambdas the clause between `;` or `{` and the goal), solve, goal type,
  context, goal and context (and inferred, and checked), helper function type, infer and
  normalise (in a goal or read in the minibuffer), why in scope, module contents, search
  about, constraints, all goals, implicit and irrelevant arguments, abort, quit, restart,
  remove annotations. Prefix arguments choose the normalisation as agda2-mode's do. The goal's
  text is sent with its range; a blank goal reads the input in the minibuffer.

## AGDA-0004 Highlighting as ranges over the tree-sitter colours, mapped as the owner maps

- **Date:** 2026-11-15
- **Decision:** each highlighted stretch becomes a range (owner `agda`) with the face
  `agda-<aspect>` of its first text aspect, whose value holds the definition site
  (`(file position)`), and a range per problem aspect (`agda-unsolvedmeta`,
  `agda-terminationproblem`, ...). Highlighting applies only when the buffer's content is
  what it was when the command was sent (`content_state`) and no give or case split has
  changed it since, as agda2-mode drops highlighting after an edit. The renderer
  (`engine/src/leaf.rs`) colours text from range faces between the tree-sitter spans and the
  `face` property, and fills the backgrounds of goals and problems before the text. Colours
  follow the owner's remapping: keyword and field as keywords; string and bound as strings;
  number and module as constants; datatype and primitive type as types; constructors,
  operators, records and primitives as `variable.builtin` (font-lock's builtin); functions and
  macros as functions; postulates in the theme's red; symbols and generalizable variables as
  operators (edom has no variable-name face). Bold is not drawn. Backgrounds have a light and
  a dark shade of our own choosing.

## AGDA-0005 Keys: a mode layer that may bind `C-c`

- **Date:** 2026-11-15
- **Context:** the core leaves `C-c` to Lisp (`keys_reserved_for_lisp_commands_are_free`).
- **Decision:** the `agda` layer (precedence 150: above `global` and buffer layers, below
  evil's states, which bind none of these keys, so they work in every state as in agda2-mode)
  is enabled only in buffers of Agda files. The test's intent is kept and made explicit: no
  layer enabled everywhere binds `C-c`, and outside a mode's buffers it is free; a mode layer
  may bind it as an Emacs major-mode map does. agda2-mode's table: `C-c C-l` (and
  `C-c C-x C-l`) load, `C-c C-f`/`C-c C-b` next/previous goal, `C-c C-SPC` give, `C-c C-m`
  elaborate-give, `C-c C-r` refine, `C-c C-a` auto, `C-c C-c` case, `C-c C-t` goal type,
  `C-c C-e` context, `C-c C-h` helper type, `C-c C-d` infer, `C-c C-w` why in scope,
  `C-c C-,` / `C-c C-.` / `C-c C-;` goal and context (inferred, checked), `C-c C-z` search
  about, `C-c C-o` module contents, `C-c C-n` normalise, `C-c C-s` solve, `C-c C-=`
  constraints, `C-c C-?` goals, `C-c C-x C-a/q/r/d/h/i` abort, quit, restart, remove
  annotations, implicit and irrelevant arguments; `M-.` go to definition (`M-,` back, shared
  with the language client's stack).
- **`g d`:** a layer whose name ends in an input state (`agda/normal`) and is enabled in a
  buffer now applies only in that state, as context layers already did (`layer_rank`). Its
  precedence (220) puts it over evil's normal-state `g d` (the language client's).
- **Not bound:** TAB (eri-indent), `C-c C-x C-c` compile, `C-c C-i` backend, `C-c C-x M-;`,
  `C-c C-x C-s`.

## AGDA-0006 The information window

- **Date:** 2026-11-15
- **Decision:** `*Agda information*`, read-only, its text replaced (or appended to, for
  running info) on each reply, its first line the title agda2-mode shows in its mode line
  (`*All Goals*`, `*Goal type etc.*`). Shown, unless a window of the workspace shows it, by
  splitting the Agda file's window to the right, the new window taking 80 columns (at most
  half). Texts are built from the JSON in the shapes the Emacs mode shows (context innermost
  first under `———— Context ———`, errors and warnings under their rules). No highlighting of
  the information text: the JSON protocol carries none.

## AGDA-0007 The input method: a trie read from the installed Agda, cached

- **Date:** 2026-11-15
- **Decision:** `core/src/input_method/`. The table is read on a thread: `agda --emacs-mode
  locate` gives the directory of `agda-input.el`; a small reader of its Lisp (not elisp-lite,
  which runs in Racket outside the core and would need a process for a page of data) takes
  `agda-input-user-translations` and `agda-input-translations` (quoted pairs and
  `agda-input-to-string-list`) and evaluates `agda-input-tweak-all` and `agda-input-inherit`
  from the combinators they are built of. The TeX method it inherits is read from the
  installed Emacs's `latin-ltx.el(.gz)` (found from `emacs` on `PATH`, through nix's wrapper,
  or Emacs.app; gzip inflated with `miniz_oxide`): its literal rules only, about 570; the rules
  it computes from Unicode character names (Greek letters by name, accented letters) are not
  read, so `\alpha` is missing (agda-input's `\Ga` is there). With Agda 2.9.0 and Emacs 30.2:
  1,713 key sequences. The parsed table is cached in `agda-input.tsv` in edom's Application
  Support directory, stamped with the source paths, sizes and a fingerprint of
  `agda-input.el`. Nothing of either table is in the repository.
- **Typing:** on in Agda buffers (insert state with evil), toggled anywhere with `C-\`. Keys
  stay in the buffer, underlined, while a sequence is pending; candidates are shown in the
  popup at the keys (`core/src/popup.rs`, owner `input-method`), ten at a time, numbered;
  `C-f`/`<right>`, `C-b`/`<left>` select (layer `input-method`, on only while pending), a digit
  that continues nothing chooses, a key that continues nothing commits and is typed, any other
  key commits first, `DEL` takes back a key. A sequence that cannot go on and has one
  translation commits at once. The commit is part of the typing's undo step.
- **Not done:** the agent-review composer (no such buffer yet). Prompts: AGDA-0010.

## AGDA-0008 Tests

- **Date:** 2026-11-15
- **Decision:** `core/tests/agda.rs`. A fake Agda (`MemProcesses::piped_program`) replays a
  session recorded from Agda 2.9.0 on a ten-line file (`fixtures/agda-session.jsonl`, paths
  rewritten): load, goal and context, case split and the load after it, give, refine, infer,
  normalise, driven by keys. Real runs when `agda` is on `PATH`: the same file loaded, given
  and split, and the installed input table read and then taken from the cache; skipped,
  saying so, otherwise.

## AGDA-0009 set-input-method, a default, and the TeX method

- **Date:** 2026-11-16
- **Context:** the owner asked for set-input-method "so i can use agda input elsewhere". His
  Emacs binds no input-method keys of its own (surveyed 2026-11-16: `keybinds.el`,
  `evil.el`, `packages.el`); it uses Emacs's `C-\` and `C-x RET C-\`, turns the Agda method
  on in agent-review's composer, and shows doom-modeline's `input-method` segment.
- **Decision:** two methods, `Agda` and `TeX` (`InputMethod`, `core/src/input_method/`). The TeX table is the
  literal rules of the installed Emacs's latin-ltx.el, already read for the Agda method's
  inheritance, as a table of its own, cached beside the Agda one (`tex-input.tsv`, the same
  stamp). Each buffer has at most one method on. `set-input-method` (`C-x RET C-\`) reads a
  name with completion (the default first, empty input takes it), turns it on in the current
  buffer and makes it the default, as Emacs's sets `default-input-method`; with an argument
  from Lisp it takes the method of that name. `toggle-input-method` (`C-\`) turns the buffer's
  method off, or the default on, asking with set-input-method's prompt when there is no
  default; `C-u C-\` always asks and makes the answer the default (Emacs's takes it from
  `input-method-history`, which comes to the same). `set-default-input-method` is the option
  for init files (`(run-command "set-default-input-method" "TeX")`, `"none"` for none). The
  session keeps the default (`(input-method "Agda")`). Read-only buffers other than
  terminals and web pages refuse a method (`*Messages*`, help buffers): nothing is typed
  there.
- **Mode line:** the method's title as Emacs gives it (`∏` for Agda, as agda-input.el's
  `quail-define-package` says; `\` for TeX), on the right before the line endings, where
  doom-modeline's segment is. A click runs toggle-input-method.
- **Keys:** `C-\` (global, and now also in `terminal/insert` and `web/insert`, where it used
  to go to the program or the page; a terminal loses `C-\` as SIGQUIT, which `C-c C-\`'s
  interrupt and the program's own keys cover), `C-x RET C-\` (global; edom bound nothing on
  `C-x` before). No leader key: the owner's Emacs has none, and `SPC t` is his terminals'.
- **Alternatives:** a method per buffer chosen each time with no default (Emacs has one);
  the TeX method's computed rules (Greek and accented letters by Unicode name), which need
  Emacs's character names.

## AGDA-0010 Prompts inherit the method of their buffer

- **Date:** 2026-11-16
- **Decision:** every prompt (`:`, `/`, `M-x`, the pickers, bookmark names, helia titles: all
  go through `Editor::prompt`) starts with the method of the buffer it was opened from, as
  Emacs's minibuffer inherits `current-input-method`; `C-\` in the prompt toggles the prompt's
  own, and it ends with the prompt (pending keys and popup too). Typing in the prompt is the
  buffer path of AGDA-0007: keys underlined in the input, matched against the candidates as
  typed. With no default, `C-\` in a prompt turns on the method of the buffer below rather
  than asking (a prompt cannot open another). The popup is drawn at the keys in the prompt's
  line, above it. A web page's field edited in a buffer (`C-g`, WV-0042) starts with the
  page's method.

## AGDA-0011 Terminals and web pages: keys composed in edom

- **Date:** 2026-11-16
- **Context:** in a terminal's or a page's insert state the keys go to the program or the
  page, so they cannot wait in the buffer, underlined, until the sequence resolves.
- **Decision:** a detached sequence. The keys resolve as before (`terminal-pass-key`,
  `web-pass-key`, the ESC of either), so describe-key still says where a key goes; those
  commands give the key to the input method first. A key that starts a sequence is held in
  edom, not sent; so is each key that continues it; when it resolves, what it became is sent:
  to a terminal as typed keys through the key encoder (one key per character, encoded as the
  program asked; no bracketed paste), to a page as typed text
  (`__edom.type`, `execCommand('insertText')` in the focused field, the path a key that
  reaches the editor already took). Keys that go nowhere are sent as typed (`\=x`). `DEL`
  takes back a held key, `C-f`/`C-b`/arrows select, a digit chooses; `ESC` puts the selected
  translation in and does nothing else, so ESC reaches the program (TERM-0021) or leaves
  insert state only when nothing is pending. Any other key ends the sequence first. A host
  asks `web_key_goes_to_page` for every key: while a method is on, a key that starts a
  sequence, and every key while one is pending, is the editor's.
- **Showing it:** in a terminal the popup is at the terminal's cursor with the held keys drawn
  there, underlined (`Popup::preedit`); the grid is drawn under the scene while it is shown
  (the overlay path of the terminal pass). A page's web view is a native view over its
  window, so nothing drawn there is seen: the echo area shows the keys and the translations
  instead (quail's guidance in the echo area: `∏ \r  *1.→ 2.⇒ 3.⇛`). The page does not report
  its focused field's rectangle, so there is no popup near the field.
- **Lost:** while a sequence is pending on a page, a key other than these (TAB, an arrow
  without a selection to move) ends the sequence and is not given to the page: the host has
  already handed it to the editor, which can type text and `RET` into a page but not post
  other keys.

## AGDA-0012 Tests

- **Date:** 2026-11-16
- **Decision:** `core/tests/input_method.rs`: set, toggle, `C-u C-\`, `C-x RET C-\`, the
  default as an option and in the session, read-only buffers; a prompt inheriting and
  toggling; a terminal (MemProcesses' scripted shell: what reaches the pty, `DEL` and `ESC`
  while pending and not); a web page (the test plays the host: which keys the host keeps,
  the `__edom.type` scripts, the echo text). `core/tests/agda.rs`: the installed TeX table.
  Engine: the mode line's title, the popup at a prompt's keys and at a terminal's cursor
  with the grid under it, the click.

## AGDA-0013 The TeX method's computed rules, from the machine's character names

- **Date:** 2026-11-16
- **Context:** latin-ltx.el makes most of the TeX method from Unicode character names:
  `\alpha` from `GREEK SMALL LETTER ALPHA`, `\'e` from `LATIN SMALL LETTER E WITH ACUTE`,
  `_1` from `SUBSCRIPT ONE`, `\yen` from `YEN SIGN`. It runs over `ucs-names` when it is
  compiled, which edom cannot do: there is no Emacs to ask, and copying the table it
  produces would put GPL data in the repository. AGDA-0009 left these out.
- **Decision:** read the names at run time from what the machine has, and do each computed
  rule in Rust (`ComputedRule`, `core/src/input_method/table.rs`). The names
  (`core/src/input_method/names.rs`) are what `ucs-names` has: each character's name and its
  Unicode 1.0 name (Emacs gets `\lambda` from the old `GREEK SMALL LETTER LAMBDA`, and `_1`
  from `SUBSCRIPT DIGIT ONE`), without aliases. They come from a `UnicodeData.txt` where the
  system has one (`/usr/share/unicode`), else from the tables of the Perl macOS ships
  (`/System/Library/Perl/*/unicore`: `Name.pl`, less the aliases `To/NameAlia.pl` lists,
  and the old names of `To/Na1.pl`). The rules are recognised by the words of character names
  their regular expression mentions in the installed latin-ltx.el (decision 0178; first by
  the expression's text) and expanded where they stand in its rule list, with its
  `latin-ltx--mark-map` read from the file; a key given twice takes its last translation,
  as quail's rules do, so the hand-written `\epsilon` and `\phi` after the Greek rule win.
  The cache's stamp names the name files and their sizes. The Agda method inherits the
  computed rules too, as it does in Emacs.
- **Measured** against the installed Emacs 30.2's TeX method (its quail map dumped in batch
  mode for the comparison, not kept): 1,611 of its 1,670 keys, every one with the same
  translation, none extra. The 52 missing are characters added after Unicode 13.0, the
  version of macOS's Perl tables (most are Unicode 14's modifier letters, `^\capital b` and
  the like, and `\som`); the other 7 are ASCII translations, which edom leaves out.
- **Not in Emacs, so not here:** `\mathbb{N}`. The TeX method has `\Bbb{N}` (and the Agda
  method `\bN`).
- **Alternatives:** a crate of names (`unicode_names2`, a new dependency of about 1 MB);
  Emacs's own `uni-name.el` (a char-table in unidata-gen's encoding, much harder to read);
  macOS's ICU (`u_charName`, which needs `unsafe` glue and has no Unicode 1.0 names).
- **Tests:** `core/src/input_method/names.rs` (both formats);
  `computed_tex_rules_are_made_from_character_names` in `table.rs` (a fixture in
  latin-ltx.el's shape, written for the test); the installed table in `core/tests/agda.rs`
  (`\alpha`, `\lambda`, `\'e`, `_1`, `^2`).

## AGDA-0014: `g d` jumps from where it was pressed

- **Context:** `g d` on a file not loaded yet loads it and jumps when Agda is done. A load
  that ends in an error moves point to the error, as `agda2-mode` does, and the jump then
  went to the definition of what was at the error (often `Set`, in `Agda/Primitive.agda`),
  or said "No definition site known here". Pressing `g d` again during a long load said
  the same.
- **Decision:** the pending jump remembers where `g d` was pressed; when the load is done,
  point goes back there and the jump is made from it. The error stays in `*Error*`.
  Pressed again while the load runs, `g d` moves the pending jump to the new point and says
  "Still loading the file to find the definition…".
- **Alternatives:** not moving point to errors during a `g d` load (two kinds of load to
  keep apart); refusing `g d` until the file is loaded (as Emacs, which needs `C-c C-l`
  first).
- **Tests:** `goto_definition_with_the_real_agda` and
  `goto_definition_past_an_error_with_the_real_agda` in `core/tests/agda.rs` (the real
  Agda, skipped without it).

## AGDA-0015 Agda's front end is the `agda` package

- **Date:** 2026-11-18
- **Context:** Decision 0039's plan moves features out of the core.
- **Decision:** `core/src/agda/` is `packages/agda` (crate `edom-agda`, package `agda`,
  enabled by default, its program `agda`), with its tests and their recorded session
  (`packages/agda/tests/agda.rs`, `packages/agda/tests/fixtures/agda-session.jsonl`),
  AGDA-0014's included (`pending_goto` still holds the buffer and the point). Command
  names, the `agda` and `agda/normal` layers, their keys, faces, the information window and
  behaviour are unchanged. The core gives it a buffer's file through a new hook,
  `FileMode` (called wherever the core gives a buffer its language from its path: visited,
  written to a new name, moved), and asks it for the mode line's job (`BufferJob`).
  `Buffer::content_state` is public, for the highlighting's check that the text did not
  change. Disabling the package stops Agda and takes its colours, goals and layers off the
  buffers; enabling it gives open Agda buffers their mode again.
- **What stays in the core:** the input methods (TeX and Agda; evil-tex and every buffer
  use them, not only Agda files). Reading Agda's table runs `agda --emacs-mode locate` as
  the core's principal `input-method` now (it was `agda`, the package's name, whose list
  goes when the package is disabled), so `list-grants` names it so.
- **Not a crate dependency on lsp:** the jump back (`M-,`) is the core's list of places
  (`Editor::remember_jump`, decision 0043), which the core's `xref-go-back` reads
  (decision 0051; it was the lsp package's `lsp-go-back`); Agda needs nothing of the lsp
  crate. Without the lsp package, `M-.` and `g d` still go to Agda's definitions in Agda
  buffers, and `M-,` goes back from them.

## AGDA-0016 The information buffer belongs to no workspace and opens beside the file

*Superseded by AGDA-0017: the information buffer belongs to the workspace of the file
checked.*

- **Date:** 2026-11-18
- **Context:** `*Agda information*` was made in whatever workspace was current, and shown
  by splitting a window of the workspace on screen. A load finishing while the Agda file's
  workspace was hidden split a window of the visible one; a load from a second workspace
  split a window there and then could not show the buffer in it (a buffer is shown only in
  its own workspace's windows), leaving the file shown twice.
- **Decision:** the buffer is made under the root, in no workspace, so every workspace
  can show it. It is shown beside the Agda file's window, in that window's workspace: the
  one on screen if the file has a window there, else any of its windows; a file in no
  window gets nothing split. A workspace already showing the buffer gets no second
  window, and an old information buffer that belongs to another workspace is not split
  for at all.
- **Alternatives:** one information buffer per workspace (more buffers named alike, and
  the commands that read "the" information buffer would have to choose); showing nothing
  for a hidden workspace (the window would be missing when the owner comes back).

## AGDA-0017 The information buffer belongs to the workspace of the file checked

- **Date:** 2026-11-19
- **Context:** AGDA-0016 put `*Agda information*` in no workspace, so every workspace
  offered it (in its buffer list and when cycling buffers), and a load from a second
  workspace left the first workspace's information window open beside a file Agda no
  longer had loaded. The owner wants it only where Agda was loaded.
- **Decision:** the buffer is made in the workspace of the Agda file's window (the
  window on screen if there is one there, else any; the file's own workspace if it is
  in no window). When a file in another workspace is checked, the old buffer's windows
  are deleted, the buffer is removed, and a new one is made in the new workspace, so
  there is only ever one and it never shows the output of a file no longer loaded. An
  information buffer of no workspace, brought back from a session saved before this,
  goes the same way. Supersedes AGDA-0016's "no workspace"; the rest of it stands.
- **Alternatives:** one information buffer per workspace over the one Agda process
  (the buffers of workspaces not checked last go stale, since Agda holds one file);
  one Agda process per workspace (more processes and state for little gain).

## AGDA-0018 `g d` before a load: the file and its imports, read without Agda

- **Date:** 2026-11-21
- **Context:** `g d` and `M-.` go where Agda's highlighting says, and that comes only with
  a load, so on a file not loaded they loaded it first (AGDA-0014): minutes on a big
  Cubical or agda-categories file. The owner: "Agda should be able to g d before
  loading."
- **Decision:** when Agda's highlighting is of the text as it is (the buffer's
  `content_state` when the highlighting came, kept across the front end's own `?` to
  `{!!}`), or the site it gives is in another file (an edit of this one does not move
  it), the jump is Agda's, exactly as before. Otherwise it is made at once from the text:
  - **The scan** (`packages/agda/src/scan.rs`, pure): a lexer for Agda's tokens (names are
    runs of anything but blanks and `(){};@"⦃⦄⦇⦈`; comments, pragmas, strings, characters
    and the insides of holes skipped; the prose of literate files blanked as `goals.rs`
    finds their code) and a scan by layout of what a file declares: type signatures at any
    depth (`f g : A`), `data` and its constructors, `record` and its `constructor` and
    fields, `postulate`, `primitive`, `variable`, `macro`, `pattern` synonyms, `module M`
    (its names scoped `M.x`) and `module M = N ...` (an alias of `N`), `private` blocks (not
    exported), a clause's `where` block (its definitions in scope in that clause only), and
    the imports: `open import`, `import ... as`, `open M`, with `using`, `hiding`,
    `renaming` and `public`, over the lines indented under them. Tree-sitter-agda is not
    used for this: its tree is the editor thread's, it is not there for the files imported,
    and the grammar (1.3) loses the layout of much real Agda (mixfix names, Unicode
    operators, `where` blocks), where a scan of lines by their columns does not.
  - **The imports** (`library.rs`): the file's own root (the directory its module name
    says: `/x` for `/x/A/B.agda` of `A.B`), the include directories of the nearest
    `.agda-lib` upwards, and those of the libraries its `depend:` names (and theirs), found
    in the files Agda's `libraries` and `libraries-*` list in `$AGDA_DIR` (`~/.agda` by
    default), a library `name-1.2` answering `depend: name`; Agda's own library where an
    Agda that embeds its data writes it (`$AGDA_DIR/share/<version>/lib/prim`). A module
    `A.B` is `A/B.agda` (or `.lagda`, `.lagda.md`, ...) under the first root that has it.
    An opened import's public re-exports are followed three modules down, with every
    import's directives applied in turn: cubical's `Cubical.Data.Nat` re-exports
    `Cubical.Data.Nat.Base`, which re-exports `Agda.Builtin.Nat` renamed (one level, as
    first planned, did not find `ℕ`). `open R` of a record or module an import exports
    (`open Category C`) brings its fields in.
  - **The lookup:** a name of the file's own wins (an imported one of the same name would
    be ambiguous to Agda), a `where` block's only inside its clause; then the opened
    imports'; then a mixfix name by one of its parts (`+` of `_+_`); then, for a name no
    file read declares, the import directive that brought it in, from furthest down
    (`renaming (Nat to ℕ)`, `primHComp to hcomp`). `M.x` looks in the import `M` names (its
    alias or module name, then modules within it), the file's own module or record `M`,
    those of what it opens, and through `module M = N`. On the qualifier of `A.B.x`, the
    module `A.B`; a module's name in an import is its file.
  - **What it does:** one definition: jump, with the jump remembered for `M-,`. Several:
    the picker of places with preview (`pick_places`, the language client's), "Definitions
    of NAME: ". None: "No definition of NAME found without loading; C-c C-l loads the file,
    and then g d asks Agda". Nothing is loaded; once a load's highlighting is current, `g d`
    is Agda's again by itself. `C-u M-.` keeps AGDA-0014's way: load, then go as Agda says.
  - **Off the editor thread:** every file is read and scanned on a thread of the
    package's (the scan of AGDA-0019, which keeps each buffer's scope ready, so a `g d`
    usually answers in the command, under 2 ms on cubical's `HLevels.agda` in a debug
    build); a `g d` before the scope is ready starts its own scan with a progress reporter
    (`C-g` cancels it) and jumps when it is done, if point has not moved. Scans of files
    are kept by modification time and length; where libraries and modules are, for 20
    seconds.
- **Trust:** reading the source files of the project and of the libraries it declares is
  reading only: nothing is run, no program of the project's and not Agda (whose data
  directory is not asked of it). It is allowed in an untrusted directory, as opening those
  files in a buffer would be.
- **Not handled:** what only Agda's scope checking knows: bound variables (`n` in
  `f n = n`), instance arguments found by search, `syntax` declarations, names made by
  macros or reflection (`unquoteDecl`), parameterised module applications beyond the alias
  (`module M = N A` is `N`'s names, not re-checked), `open ... public` more than three
  modules down, `using`/`hiding` of the qualified form, names Agda's primitive modules
  declare when its data directory is not on disk (the renaming or `using` that brought
  them in is offered instead), and `data`/`record` definitions split by `interleaved
  mutual` beyond their first lines.
- **Alternatives:** loading in the background on opening (still minutes, and it runs
  Agda in untrusted directories); Agda's `.agdai` interface files (a binary format of
  Agda's version, not documented); tree-sitter-agda's tree (above); a project-wide index of
  every file (more reading than the imports need).
- **Tests:** `packages/agda/tests/goto.rs` (a project in a `MemFs`: same file, a `where`
  block's definition and two `helper`s of two clauses, a constructor through `import ... as
  N`, a field through `open _×_ public`, a postulate, a data type of a `depend:` library
  re-exported publicly, an operator by its part, an import's module, the list of two
  `size`s, the message for a bound variable, `M-,` back, `g d` in evil, a `g d` before the
  scan, an untrusted directory) and `packages/agda/tests/agda.rs` (with the recorded
  session: nothing sent to Agda for a `g d` before a load, `C-u M-.` loading first, Agda's
  site used while its highlighting is current and the file read after an edit); the scan's
  and the libraries' units in `scan.rs` and `library.rs`. Supersedes AGDA-0014 for `g d`
  without a prefix argument.

## AGDA-0019 Agda's colours before a load, from the same scan

- **Date:** 2026-11-21
- **Context:** before a load an Agda file has tree-sitter-agda's colours only, which call
  every identifier a function; the owner wants it "highlighted well before any load".
- **Decision:** the scan of AGDA-0018 also colours the file: each name it uses is a range
  (owner `agda-syntax`) with Agda's face for what it names, `agda-datatype`,
  `agda-inductiveconstructor`, `agda-field`, `agda-function`, `agda-postulate`,
  `agda-record`, `agda-primitive`, `agda-module`, `agda-generalizable`, `agda-macro`
  (qualifiers as modules), and each hole (`?`, `{! !}`) is `agda-goal`. The renderer draws
  ranges over the tree-sitter colours (AGDA-0004), so keywords, symbols, pragmas,
  comments, strings and numbers stay tree-sitter's, which Agda's faces inherit anyway
  (`agda-keyword` is `keyword`, ...). Names bound in brackets (`{A : Set}`) are not
  coloured, nor a generalisable variable's name on a clause's line (there it is bound).
- **Agda's wins:** the first highlighting of a load that colours text removes the
  syntactic colours, and while Agda's highlighting is in the buffer (also stale, after
  edits, as before) none are drawn; the scan keeps going for `g d`. Agda's highlighting
  cleared (a new load starting, `C-c C-x C-d`, quitting Agda) brings them back.
- **When:** a buffer is scanned when it becomes an Agda buffer, and again when its text
  changed: the scan waits 150 ms and gives up if the text changed meanwhile, so typing
  does not scan; one scan runs at a time, the selected buffer's first. A scan's colours
  apply only to the text it read; on the editor thread only the ranges that differ are
  added and removed (all of them replaced when more than 64 go). The whole text is
  re-lexed on the thread each time (46 ms on cubical's `HLevels.agda`, 900 lines, with
  the 13 modules it imports and what they re-export, in a debug build, the first time; 30 ms on a 37 KB file of
  cubical-categorical-logic), not incrementally by tree-sitter's changed ranges: the
  scope of a name can change with an edit anywhere (a new signature, an import), and the
  cost is off the editor's thread.
- **Not done:** colouring the lines edited after a load with the scan (they keep Agda's
  stale colours, or none, as before); bound variables' `agda-bound`; operators' and
  symbols' own faces where tree-sitter has none.
- **Tests:** `names_are_coloured_by_kind_before_a_load` and `colours_follow_edits` in
  `packages/agda/tests/goto.rs`;
  `agdas_highlighting_replaces_the_colours_found_without_it` in
  `packages/agda/tests/agda.rs` (constructor, data type, postulate, function and goal
  coloured before the load; none after it, nor after an edit; back after removing the
  annotations).
## AGDA-0020 The program is the setting `agda-program-name`

- **Date:** 2026-11-21
- **Context:** The program Agda is run with could be changed only from Rust
  (`set_agda_program`), so an init file could not name another Agda (a versioned one, a
  wrapper); agda2-mode has `agda2-program-name` for this.
- **Decision:** the package has one setting, `agda-program-name` (decision 0133's name for
  agda2-mode's `agda2-program-name`), of kind `Program`, default `"agda"`, so the package may
  run what the owner names there and nothing a package's code names. It is read when Agda
  starts and for the input method's table; `set_agda_program`, a whole command line, still
  wins when a front end sets one.
- **Alternatives:** the setting named `agda2-program-name` (no package's setting may take
  another prefix; the name says which Emacs option it stands for); a list of arguments too
  (agda2-mode's `agda2-program-args`; not asked for).

## AGDA-0021 `g d` is `external`; the information buffer's command is `local`

- **Date:** 2026-11-21
- **Context:** `agda2-goto-definition-keyboard` was declared `local`, but with a prefix
  argument it saves the file and runs Agda on it; `agda2-display-information-buffer` was
  `pure`, but it makes a buffer and splits a window (spec/packages/agda D9).
- **Decision:** a command's class is the most it may do: `g d` is `external`, as the lsp
  package's `lsp-find-definition` (which asks a server) already is, and showing the
  information buffer is `local`.
- **Alternatives:** two commands for `g d`, a `local` one without loading and an `external`
  one with (agda2-mode has one; the owner's keys name one); leaving `local` and checking
  the class per call (the core checks a native command's class after it returns, by its
  edits, and running a program is not an edit it sees).

## AGDA-0022 Bounds on what Agda and the scan may make the front end hold

- **Date:** 2026-11-21
- **Context:** the hardening pass found a line of Agda's output with no break grows the
  reader's carry without limit, `*Type-checking*` grows with every `RunningInfo`, a buffer of
  any size is copied and scanned, a scan thread that panics stops every later scan, a
  pending `C-u g d` outlives the load it waited for, and a goal reply about a goal the
  owner broke edits the wrong text (spec/packages/agda D2 to D8).
- **Decision:** a line over 256 MiB is dropped up to its break, with a message; the
  information buffer keeps the title and the last 10,000 lines of running information; a
  buffer over 8 MiB is not scanned; the scan runs under `catch_unwind`, a panic giving a
  failure that frees the next scan (the same text is not tried again until it changes, so a
  text that makes the scan panic does not make it panic on every poll); a quit, restart,
  abort or the end of Agda drops the pending `C-u g d`; a goal reply applies only while the
  goal's range is a whole `{! ... !}`.
- **Alternatives:** retrying a panicked scan of the same text at the next poll (R36 allows
  it, but it would panic again each poll); restarting Agda on `agda2-restart` at once
  (agda2-mode does; Agda would then load nothing until a command, and starting it costs
  seconds for a file the owner may not touch again).

## AGDA-0023 Information goes where the command was run

- **Date:** 2026-11-23
- **Context:** the owner: "agda information is still popping up in other workspaces
  erroneously": "I loaded (C-c C-l) or ran a goal command in workspace A, switched to
  workspace B (Cmd+h/l) before Agda finished, and the info window appeared in B". He uses
  several frames (`alt-c` makes one). AGDA-0017 put the information beside a window of the
  file of the command running, preferring one on screen. A frame made while the file was
  current shows the file in its new workspace B as a guest (WIN-0020), and the window
  stays when the frame is closed. The tests (`packages/agda/tests/workspaces.rs`) showed,
  against the code before this decision:
  - A load or goal command run in A, then the owner going to B, either by B's frame or
    with `workspace-right` once that frame was closed: B's window of the file was split
    for the information, and the information buffer left A. This is the only way the
    tests reproduced the owner's report.
  - A load run from B's guest window and answered while the owner was back in A's frame
    split a window of A.
  - Output after Agda's prompt went to the selected window of the workspace on screen.
  - A plain switch to a B that does not show the file put nothing in B, with the
    recorded session and with the real Agda 2.9. That covered load, goal commands, a case
    split and its reload, `C-c C-a`, a queued give, and Agda ending with an error.

  Agda 2.9, run by hand, prints its prompt when it starts and after every command's
  replies, with all the replies before it, so the front end's prompt count is right.
- **Decision:** a command carries where it was run: the current workspace and the window
  whose keys ran it when that window showed the file, else the file's own workspace. A
  command queued by another (the load after a case split, the gives of a solve) carries
  the first one's. The information goes to that workspace, beside that window while it
  still shows the file, else beside a window of the file there, else in no window. A
  window of another workspace or frame is never split. With no command running, the
  command sent last decides. The selected window is used only by
  `agda2-display-information-buffer` before any command was sent.
- **Alternatives:** the file's workspace whatever window ran the command (a load run from
  B's guest window would answer in A, where the owner was not looking); the window of
  the file on screen (AGDA-0017, which is the bug); dropping what arrives with no
  command running (it would lose an error Agda prints as it ends).

## AGDA-0024 The information window fits what it shows

- **Date:** 2026-11-25
- **Context:** the owner: "when agda is all done, it should shrink the size of the buffer,
  bc it wastes visual space". The window was made 80 columns wide beside the file (his
  Emacs setup's width) and kept that width whatever it showed, so `*All Done*` took 80
  columns. agda2-mode fits its information window with `fit-window-to-buffer` after each
  write, at most `agda2-information-window-max-height` (0.35) of the frame; it fits the
  height only, its window being below the file. The core could resize a window by a share
  (`resize_window`, R28) but had no fit, and packages could not resize windows at all.
- **Decision:** the core gains Emacs's `fit-window-to-buffer` along one axis
  (`spec/core/windows.md#R86`: lines, or the widest line and a column, between bounds), a
  command of that name, and `window_split_axis`; the package API (29) gains those and
  `window_share`. Each write of the information buffer fits its window in the command's
  workspace along the axis of its split: beside the file between 20 columns (`*All Done*`
  and a margin) and the lesser of 80 and half the frame; above or below it between 2 lines
  and 35% of the frame. The package remembers the window and the share it left it at; a
  different share means the owner resized it, and that window is left alone until the
  information is shown in another one. The setting `agda-information-window-fit` (default
  on) turns it off.
- **Alternatives:** shrinking only on `*All Done*` (goals and errors would keep a width they
  do not need, and a short goal list wastes as much space); remembering the size in columns
  rather than the share (the host reports sizes after a layout change that can differ by a
  column from the core's estimate, which would read as a hand resize); fitting the height
  as agda2-mode does (the window is beside the file in edom, so the height is the frame's);
  fitting every time even after a hand resize (the owner's size would be lost on the next
  reply).
