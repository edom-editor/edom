# Keymaps

## 1. Scope

This part turns key presses into command names. It owns the key syntax (chords and
sequences), the translation of a macOS key event into a chord, the keymap layers and their
precedence, prefix keymaps (a key bound to a layer), command remapping, the lookup
algorithm, key dispatch (pending sequences, undefined keys, the help key), which-key's
query, `describe-key`, `describe-key-briefly`, `where-is` and the keymap part of
`describe-mode`, the leader and localleader keys, and edom's own repeat of held keys.

It is not responsible for what the commands do once named (spec/commands.md), the prefix
argument's value (spec/commands.md), evil's states, operators and motions
(spec/evil.md; this part only says which evil layers are on in which state), the
minibuffer's keys (spec/minibuffer.md), or the defaults bound in each layer: those are
listed in `docs/reference/keys.md`, which `core/tests/guide_keys.rs` checks against a fresh
editor. The keys of a terminal, a web page, a PDF and a transient menu, which take the
keyboard in some states, are their parts' specifications; this part states only how they
take over lookup (R30).

## 2. Terms

- **Chord**: one key press: a set of modifiers (control, meta, super, shift) and a base key.
- **Key sequence**: a non-empty list of chords.
- **Named key**: a base key written by name: `RET`, `TAB`, `SPC`, `ESC`, `DEL`, `<delete>`,
  `<left>`, `<right>`, `<up>`, `<down>`, `<home>`, `<end>`, `<prior>`, `<next>`, `<f1>` to
  `<f12>`.
- **Layer**: a named keymap: a trie from key sequences to bindings, a precedence (a signed
  32-bit integer), a definition order (a counter, newer is greater), a flag "enabled
  everywhere", a list of buffers it is enabled in, labels (names of key sequences for
  which-key) and remappings (command to command).
- **Binding**: what a layer holds at the end of a key sequence: a command name, a prefix
  (more keys follow in the same layer), a prefix keymap (the keys after it are looked up in
  another layer), or an "under" binding (the keys after it are looked up below a prefix of
  another layer; used for the leader, R40).
- **Active layer** (in a buffer): a layer enabled everywhere or enabled in that buffer.
- **Context layer**: a layer named `page`, `role:ROLE`, `element:NAME`, or the name of a
  kind of document (`web`, `pdf`, `terminal`, `edit-client`, `undo-tree`, `export`,
  `help-mode`, `settings-list`, or a package's focus layer such as `dired`), optionally
  followed by `/STATE`. It is consulted when a node between the focused node and the root
  brings it; it needs no enabling.
- **Input state**: one of `emacs` (evil off), `operator` (evil on with an operator
  pending), `normal`, `insert`, `visual` (any of the three visual states). A layer whose
  name ends in `/STATE` for one of these five applies only in that input state.
- **Depth** (of a layer, for a lookup): `usize::MAX` for an active layer; for a context
  layer, how many nodes up from the focus the node that brings it is (0 is the focus).
- **Alias**: another name of a layer (decision 0125), such as `dired-mode-map` for `dired`.
- **Pending keys**: the chords typed so far of a sequence that is a prefix.

## 3. Interface

### Key syntax

As `docs/reference/protocol.md` section 10, made precise by R1 to R8.

### Commands

| Command | Effect | Default keys | Contract |
|---|---|---|---|
| `describe-key` | pure | `C-h k` (global), `SPC h k` (leader) | Reads the next complete key sequence instead of running it and shows *Help* for it (R50, R51). |
| `describe-key-briefly` | pure | `C-h c` (global) | As `describe-key`, answering in one line in the echo area (R52). |
| `where-is` | local | `C-h w` (global), `SPC h w` (leader) | Reads a command name and says its keys (R55). |
| `which-key-show` | pure | `C-h` after any prefix that does not bind `C-h` | Shows the which-key panel at once (R62). |
| `which-key-mode` | local | none | Minor mode: whether the panel appears by itself after the pause (R61). Global. |
| `set-key-repeat` | local | none | Sets `key-repeat` from two numbers, or `"off"` (R72). |
| `keyboard-quit` | local | `C-g` (global) | Among its other effects (spec/commands.md), ends `describe-key` reading and abandons the pending keys and any wait for a prefix keymap (R25). |

### Settings

| Setting | Type | Default | Who may set it |
|---|---|---|---|
| `evil-leader-key` | string, a key sequence or empty | `"SPC"` | init files (`setopt`), `M-x`, anyone who may set core settings |
| `evil-leader-alt-key` | string | `"C-c SPC"` | as above |
| `evil-localleader-key` | string | `"SPC m"` | as above |
| `evil-localleader-alt-key` | string | `"C-c SPC m"` | as above |
| `key-repeat` | `#f` or a list of integers `(DELAY-MS INTERVAL-MS)` | `#f` in the core; the app's front end sets its default to `(180 20)` | as above |

The which-key pause (default 300 ms), whether it is on, and whether a pending operator
counts as a sequence in progress are held by the editor (`WhichKeySettings`), set through
`Editor::set_which_key_settings` and `which-key-mode`; they are not settings of the
registry.

### Lisp (the control Lisp, `lisp/control/main.rkt`)

- `(keymap-set MAP KEY DEF)`: bind; `DEF` `#f` unbinds. `MAP` is a keymap's name (a symbol
  ending in `-map`, or one of `global-map`, `evil-normal-state-map`,
  `evil-visual-state-map`, `evil-insert-state-map`, `evil-motion-state-map`,
  `evil-operator-state-map`) or a list of them.
- `(keymap-unset MAP KEY)`, `(define-keys MAP KEY DEF ...)`, `(keymap-label MAP KEY LABEL)`.
- `(evil-define-key STATE MAP KEY DEF ...)`: `STATE` is `'normal`, `'visual`, `'insert`,
  `'operator`, `'emacs`, `'motion` or a list of them; `MAP` a keymap name, a list, or
  `'global` (R45).
- `(leader KEY DEF [LABEL])`, `(leader-unset KEY)`, `(leader-group KEY LABEL)`,
  `(localleader MAP KEY DEF [LABEL])` (R40 to R44).

These send the protocol's `bind-key`, `unbind-key` and `label-key`
(`docs/reference/protocol.md` section 7).

### Rust (`edom_core::Editor`, re-exported to packages through `edom_api`)

`define_layer(name, precedence)`, `has_layer`, `alias_layer(alias, layer)`,
`resolve_layer`, `layer_display_name`, `layers()`, `set_layer_enabled(layer, on)`,
`set_layer_enabled_in(layer, buffer, on)`, `layer_is_active`, `bind_key`,
`bind_key_str`, `unbind_key`, `unbind_key_str`, `bind_keymap`, `remap_command`,
`command_remapping(command, buffer)`, `layer_bindings`, `layer_keymaps`, `layer_remaps`,
`where_is(command)`, `describe_key(seq)`, `describe_key_in(buffer, seq)`,
`key_bindings(seq)`, `key_bindings_in(buffer, seq)`, `handle_key(chord) -> KeyOutcome`,
`pending_keys()`, `keys_in_progress()`, `take_replay_keys()`, `which_key()`,
`which_key_status()`, `which_key_settings()`, `set_which_key_settings`,
`set_prefix_label`, `prefix_label`, `key_repeat()`, `set_key_repeat`,
`set_default_key_repeat`, `repeat_context()`, `repeats_held_key(chord)`,
`held_key_repeat(chord, before)`, `leader_key()`, `localleader_layers()`,
`context_layers(buffer)`. The engine's `chord_from_parts(logical, unmodified, modifiers)`
(`engine/src/keys.rs`) is the front ends' translation.

`KeyOutcome` is one of `Pending`, `Unbound(KeySeq)`, `Ran { command }`,
`Failed { command, error }`, `Remote(RemoteInvocation)` (a Lisp command for the caller to
dispatch).

### Predefined layers and precedences

| Layer | Precedence | On |
|---|---|---|
| `universal-argument` | 1000 | while a prefix argument is being typed |
| `minibuffer`, `minibuffer-normal`, `minibuffer-emacs` | 400 | while a prompt is open (spec/minibuffer.md) |
| `transient` | reported as 400 | alone, while a transient menu has the keys (R30) |
| `web-hint` | 370 | while link hints are shown |
| `web`, `pdf`, `terminal` and their `/STATE` layers | 360 | context layers of those documents |
| `page`, `page/normal`, `page/emacs`, `role:link`, package focus layers (`dired`, `magit`, ...) and their `/STATE` layers | 350 | context layers |
| `evil-leader`, `evil-leader-key` | 300 | R36 |
| `input-method` | 270 | while an input method is on |
| a minor mode's `L/normal`, `L/visual`, `L/insert`, `L/operator` | 260 | where the mode is on, in that state |
| a major mode's `L/normal`, `L/visual`, `L/insert`, `L/operator` | 250 | in the mode's buffers (and its descendants'), in that state |
| evil-tex's layers | 220 | in TeX buffers |
| `evil-normal`, `evil-visual`, `evil-insert`, `evil-operator-pending` | 210 | R36 |
| `visual-line/normal`, `/operator`, `/visual`, `visual-line/emacs` | 205 | where `visual-line-mode` is on |
| `evil-motion` | 200 | R36 |
| `override-global-map` | 150 | everywhere, once a use-package declaration binds in it |
| a minor mode's `L` and `L/emacs` | 120 | where the mode is on |
| `buffer:ID`, a major mode's `L` and `L/emacs`, `NAME/localleader` | 100 | in that buffer, in the mode's buffers |
| `global` | 0 | everywhere |

## 4. Behaviour

Rules are numbered in groups of ten by topic; a number skipped between groups was never
used.

### Key syntax

- **R1.** A key sequence string MUST be one or more chords separated by single U+0020
  spaces. The empty string, a leading or trailing space, and two spaces in a row MUST be
  rejected (`bad-key`).
- **R2.** A chord MUST be zero or more modifier prefixes followed by a key name. A modifier
  prefix is one of `C-`, `M-`, `s-`, `S-` and is recognised only when at least one more
  character follows it, so `-` is the minus key and `C--` is control-minus. Prefixes MAY
  appear in any order; the same prefix twice MUST be rejected ("repeated modifier").
- **R3.** A key name MUST be either one of the named keys, spelled exactly as in Terms
  (case-sensitive: `ret` is rejected; `<f0>`, `<f01>` and `<f13>` are rejected), or exactly
  one character that is neither whitespace nor a control character. Anything else MUST be
  rejected ("unknown key name"; "empty key" for a chord of modifiers only).
- **R4.** A chord MUST be normalised when built: the character space becomes `SPC`; shift
  on a character whose upper case is a single different character, or which is already
  upper case, is folded into that character (`S-a` is `A`, `C-S-a` is `C-A`). Shift on any
  other character (`C-S-/`) and on a named key (`S-<left>`, `S-TAB`) stays a modifier.
- **R5.** A chord MUST print with its modifiers in the order `C-`, `M-`, `s-`, `S-`,
  followed by the key name; a sequence prints its chords joined by single spaces. Parsing a
  printed sequence MUST give the same sequence.
- **R6.** A binding's key MAY instead be a remapping, written `<remap> <COMMAND>` (Emacs's
  `keymap-set`) or `[remap COMMAND]` (its vector printed), with surrounding whitespace
  trimmed. `COMMAND` MUST be non-empty and contain no whitespace; another vector form
  MUST be rejected (`bad-key`, "a vector key is [remap COMMAND]").
- **R7.** A chord types text (when nothing binds it, R27) only when it has no modifiers and
  its key is a character or `SPC`; `SPC` types U+0020.

### macOS key events

- **R8.** A front end MUST map Control to `C-`, Option to `M-` and Command to `s-`. A key
  event that is a bare modifier, a dead key with nothing to name, or a key with no chord
  (media keys) MUST produce no chord. What the system's input methods compose, while
  they are on (R106), does not come through this step but as system text (R107 to R109);
  edom's own input methods (spec/minibuffer.md does not cover them) act on chords after
  this step.
- **R9.** A named key keeps shift as a modifier (`S-<left>`), except that shift with
  nothing else on space MUST give plain `SPC`.
- **R10.** For a character key the character the layout produces with the held modifiers
  is used, and shift is then dropped (the layout applied it: shift with `/` is `?`, so
  control-shift-`/` is `C-?`), unless meta is held and that character is outside ASCII
  (a character Option composed): then the character without modifiers is used and
  shift is folded as R4 says. With caps lock, a letter arrives upper case with no shift.
- **R74.** The shell MUST NOT turn on the system's input methods (winit's IME) except as
  R106 says: outside it a key reaches edom as a key event and R8 to R10, and a macOS
  input source that composes (Kotoeri, Pinyin) composes nothing in edom. Text in other
  scripts is typed through edom's own input methods (`C-\`), or, where R106 has the
  system's on, through the system's.

### Layers

- **R11.** Defining a layer that does not exist MUST create it empty, enabled nowhere, with
  the given precedence and the next definition order. Defining one that exists MUST change
  only its precedence.
- **R12.** Layers MUST be ordered by precedence, highest first, and within one precedence by
  definition order, newest first. This order is what `layers()` reports.
- **R13.** The editor MUST predefine `global` (precedence 0, enabled everywhere) and
  `universal-argument` (1000). Creating a buffer MUST create its layer `buffer:ID`
  (precedence 100) enabled in that buffer only; killing the buffer MUST remove its layer
  `buffer:ID` and remove the buffer from every other layer's buffer list.
- **R14.** Enabling, disabling or binding in a layer that does not exist MUST fail with
  `unknown-layer` ("no keymap layer NAME"); enabling a layer in a buffer that does not exist
  MUST fail with `unknown-buffer`.
- **R15.** A name MUST resolve to a layer as follows: a layer of exactly that name, if one
  exists; else the layer its alias names; else, for `ALIAS/STATE`, the alias's layer
  followed by `/STATE`; else the name itself. An alias of an alias MUST name the final
  layer. Aliasing a name to itself does nothing.
- **R16.** A layer MUST be shown to the user (in `describe-key`, `where-is`, `describe-mode`)
  by the shortest alias ending in `-map` that names it (ties broken by string order); for
  `L/STATE` whose `L` has such an alias, as `ALIAS, STATE state`; else by its own name.
- **R17.** Defining a major mode with a layer `L` MUST define `L` and `L/emacs` at 100 and
  `L/normal`, `L/visual`, `L/insert`, `L/operator` at 250 (those that do not exist yet) and
  alias `NAME-map` to `L`. Turning a buffer to a mode MUST disable in it the layers of the
  old mode's chain and enable those of the new chain (the mode and every ancestor).
- **R18.** Defining a minor mode with a layer `L` MUST define `L` and `L/emacs` at 120 and
  the other four state layers at 260, and alias `NAME-map` to `L`. Turning the mode on or
  off MUST enable or disable those layers in the buffer, or everywhere for a global mode.

### Bindings

- **R19.** Binding `KEYS` to a command in a layer MUST make the newest binding win over what
  it conflicts with: binding through a chord that held a command (or a prefix keymap) turns
  that chord into a prefix; binding a command where a prefix was drops everything below it.
- **R20.** If `KEYS` runs, before its last chord, through a chord bound to an existing layer
  `M` (a prefix keymap) or to an "under" binding, the binding MUST be made in `M` with the
  rest of the keys (and, for "under", with `M`'s prefix put before them), recursively, at
  most 8 layers deep. Labels and unbinding go to the same place.
- **R21.** A command need not exist when it is bound; lookup MUST return the name, and
  running it fails then with `unknown-command`. Redefining the command MUST change what the
  same binding runs.
- **R22.** Unbinding `KEYS` MUST remove exactly the binding at `KEYS` (a command, a prefix
  keymap or an "under" binding, not a prefix), prune prefixes left empty, and report
  whether there was one. It MUST NOT add an "unbound" marker: what a lower layer binds
  applies again.
- **R23.** Binding a key to a layer name (`bind_keymap`) MUST make it a prefix whose
  continuations are that layer's bindings, whether or not that layer is active or exists.
  A key bound to a layer that does not exist MUST behave as a prefix with no
  continuations. From Lisp, a definition that is a name ending in `-map`, which is no
  command and is an existing layer, MUST bind the key to that layer (decision 0145).
- **R24.** A remapping in a layer `L` of `FROM` to `TO` MUST make every key whose lookup
  yields `FROM`, wherever `L` takes part in the lookup, run `TO` instead. The remapping
  MUST be chosen among the layers as a binding is (R26: precedence, then depth, then
  newest) and MUST apply once: `TO` is not remapped again. Unremapping removes it.
- **R25.** What a layer held before the Lisp runtime's first change to it (bindings, labels
  and remappings) MUST be kept; `reload-init` (`forget_lisp`) MUST put every such layer
  back as it was, so a key the init files no longer bind is edom's again. A layer removed
  since stays removed.

### Lookup

- **R26.** To look `KEYS` up in a buffer, the layers MUST be taken in the order of R12.
  A layer takes part when it is active and, if its name ends in `/STATE` for an input
  state, `STATE` is the current input state (depth: R73's rank), or when it is a context
  layer some node from the focus to the root brings, its `/STATE` (if any) matching the
  current input state (depth: that node's distance). A layer that takes part *answers*
  when walking `KEYS` through its trie (following prefix keymaps and "under" bindings at
  most 8 deep) ends on a binding. The answer MUST be that of the highest precedence at
  which some layer answers; among the layers of that precedence that answer, the one of
  least depth; among those, the newest. A prefix answer shadows a command below it and a
  command answer shadows a prefix below it.
- **R27.** The result of a lookup MUST be `Command` (with the command after R24 and the
  binding's layer), `Prefix` (the answer is a prefix, a prefix keymap, or an "under"
  binding), or `Unbound`.
- **R28.** When resolving a whole sequence (for `describe-key` and for evil), if any proper
  leading part of `KEYS` resolves to a command, `KEYS` MUST be `Unbound`: in evil's normal
  state `C-h` selects a window, so `C-h k` cannot be typed there.
- **R29.** A major mode's layer MUST answer before its ancestors' layers of the same
  precedence, whatever the order in which the layers were defined (R73).
- **R30.** While a transient menu has the keys of the buffer, only the `transient` layer
  MUST take part. While a web extension's popup, a web page or a terminal's program has the
  keyboard (in that order of checking), only that part's kept layer MUST take part, and an
  unbound single chord MUST resolve to that part's pass-through command (the key goes to
  the program or page).
- **R73.** An enabled layer that takes part in a lookup (R26) MUST rank further out than
  any node that brings a context layer. Among the enabled layers of one precedence, the
  layers no major mode of the buffer's chain brings (`buffer:ID`) MUST answer before the
  layers of that chain; among the chain's layers, those of the buffer's own mode MUST
  answer first, then its parent's, and so on (a layer `L/STATE` goes with `L`'s mode),
  whatever their definition order (Emacs's keymap parents); remaining ties go to the
  newest (R12).

### Dispatch

- **R31.** `handle_key(chord)` MUST, in order: note input for idle timers; if a question
  only the owner answers appeared less than 500 ms ago (editor clock), ignore the key and
  return `Ran { command: TYPED_AHEAD }` with a message; give the key to the web view, the
  terminal and the input method hooks; then dispatch it (R32), with evil's before and
  after hooks around it when evil is on; then bring which-key's generation up to date.
- **R32.** Dispatch MUST: (1) if keys wait for a prefix keymap a package brings (R35),
  handle the chord as R35 says; (2) if no keys are pending, describe-key is not reading
  and a command is reading a key (a character read, a query-replace answer), give it the
  chord; (3) if no keys are pending and evil reads a character (`f`, `t`, `r`), run
  `evil-char-argument` with it; (4) else append the chord to the pending keys and look
  them up (R26). A prefix returns `Pending`. A command clears the pending keys and runs
  with the prefix argument typed so far and the chord as the last key.
- **R33.** An `Unbound` sequence of one chord that types text (R7) MUST run
  `self-insert-command` (or what a layer remaps it to) when text is inserted: always with
  evil off, and only in insert state with evil on. In any other state such a chord is
  undefined.
- **R34.** An `Unbound` sequence ending in `C-h` after a prefix of two or more chords MUST
  run `which-key-show` with the `C-h` dropped from the pending keys, so the sequence goes
  on. Any other `Unbound` sequence MUST clear the pending keys, set the message
  "KEYS is undefined" (keys printed as R5), type nothing, and return `Unbound(KEYS)`.
- **R35.** When the pending keys end on a key bound to a layer that does not exist and a
  use-package declaration brings that layer, the package MUST start loading and the keys
  MUST wait: later chords are added to them; `C-g` stops the wait, clears them and runs
  `keyboard-quit`; a question opening stops the wait and clears them. When the package has
  loaded, the waiting keys MUST be offered again through `take_replay_keys` if the layer
  now exists, or a message "package P has loaded but made no keymap L" said if not; if the
  load failed they are dropped.

### Evil's layers and the leader

- **R36.** With evil on, the evil layers MUST be enabled everywhere exactly as follows
  (modal: evil on and not in insert state): `evil-motion` when modal; `evil-normal` in
  normal state with no operator pending; `evil-visual` in any visual state;
  `evil-operator-pending` while an operator is pending; `evil-insert` in insert state;
  `evil-leader` when modal, no operator is pending and the leader key is `SPC`;
  `evil-leader-key` when modal, no operator is pending and the leader key is not `SPC`.
  With evil off all of them MUST be off.
- **R37.** The leader map's keys MUST be stored in `evil-leader` after `SPC`, whatever the
  leader key is: `(leader "f f" ...)` binds `SPC f f` there.
- **R38.** When `evil-leader-key` is not `"SPC"`, that key MUST be bound in
  `evil-leader-key` as an "under" binding to `evil-leader` below `SPC`, labelled "Leader";
  the empty string binds no key.
- **R39.** `evil-leader-alt-key` MUST be bound, as an "under" binding to `evil-leader`
  below `SPC` labelled "Leader", in `global` and in `terminal/insert` (if that layer
  exists); the empty string binds none. Changing any of the four leader settings MUST
  first remove the old leader bindings of those layers and their labels.
- **R40.** Binding, labelling or `localleader` in `NAME/localleader` (by its own name or an
  alias) that does not exist MUST create it at precedence 100 when `NAME` exists, and fail
  with `unknown-layer` ("no keymap layer NAME for the localleader map ...") when it does
  not.
- **R41.** For each localleader layer `L/localleader`, `evil-localleader-key` MUST be bound
  as a prefix keymap to it, labelled "Local leader", in `L/normal` and `L/visual` (those that
  exist), and `evil-localleader-alt-key` in `L` itself. A mode with no localleader layer
  MUST leave `SPC m` as the leader map has it.
- **R42.** No layer edom defines MUST bind `C-c` followed by a letter (`a` to `z`, `A` to
  `Z`) by default (decision 0146); the only key under `C-c` on everywhere by default is the
  leader's alternative key.
- **R43.** The leader map's groups `SPC b`, `SPC f`, `SPC g`, `SPC h`, `SPC p`, `SPC q`,
  `SPC s`, `SPC w`, `SPC TAB` MUST be labelled `buffer`, `file`, `git`, `help`, `project`,
  `quit`, `search`, `window`, `workspace` when evil defines its layers.
- **R44.** Binding in a layer whose name starts with `evil-` from Lisp MUST install evil's
  layers first if they are not installed.
- **R45.** `evil-define-key` MUST bind in, for each map `M` (its layer `B`) and each state:
  `B/STATE` when `M` is not `'global`; for `'global`, `global` for `'emacs`,
  `evil-operator-pending` for `'operator` and `evil-STATE` otherwise. `'motion` MUST stand
  for `'normal`, `'visual` and `'operator`. Any other state MUST be refused.

### Help

- **R50.** `describe-key` MUST read keys without running them until they form a complete
  sequence: a prefix waits; a key that starts an evil operator waits for its motion. The
  sequence is then described in *Help* (R51), or, for a sequence that runs nothing, the
  message "KEYS is undefined" is set. Reading MUST end on `C-g`.
- **R51.** The description MUST be found as `describe_key_in` does: R28's resolution, else
  `self-insert-command` (or its remapping) in the pseudo-layer `default` for a chord that
  types text where text is inserted, else `which-key-show` in `default` for a prefix
  followed by `C-h`. Its first line MUST read `KEYS runs the command CMD (effect: EFFECT),
  bound in KEYMAP[ (remapped from FROM by KEYMAP2)], defined at FILE:LINE` (or `defined at
  FILE:LINE by Lisp package P`, or `defined by Lisp package P (claims file FILE:LINE)` when
  the source is not in the package's directory), followed by `. DOC` when the command has a
  docstring, ` Completes the operator OP (effect: E).` when the sequence completes an
  operator, and ` Shadows WHAT in KEYMAP.` for each other layer that answers (WHAT is the
  command or `a prefix`), in lookup order. A bound command that is not defined MUST read
  `KEYS is bound to CMD in KEYMAP, but that command is not defined`. The page MUST then list
  `Command:`, `Remapped from:` (if remapped), `Effect:`, `Source:` and `Package:` (if any).
- **R52.** `describe-key-briefly` MUST set one line: `KEYS runs the command CMD`, or as R51's
  messages for an undefined or unbound sequence.
- **R53.** `key_bindings_in(buffer, keys)` MUST list every layer that answers for the keys,
  sorted by precedence (highest first) then depth, newest first among equals; then the
  pseudo-layer `default` with `self-insert-command` (precedence `i32::MIN`) for a chord that
  types text where text is inserted, or, when nothing else answers, `default` with
  `which-key-show` for a prefix followed by `C-h`. While R30's parts have the keys it MUST
  list only their answer.
- **R54.** `where_is(command)` MUST list `(layer, keys)` for every layer in R12's order,
  whether or not active, with keys sorted within a layer: the layer's own bindings to the
  command, those reached through its prefix keymaps (followed at most 8 deep), but not
  through "under" bindings (the leader's alternative key is not listed again); then, for
  each command some layer remaps to `command`, that command's keys, without duplicates.
- **R55.** `where-is` MUST read a command name and say `NAME is on KEYS` (each `KEY
  (KEYMAP)`, joined by `, `) or `NAME is not on any key`.
- **R56.** `describe-mode` MUST list the layers that take part in lookup in the buffer
  (R75) by their display names, and for each such layer other than `global` with
  bindings, its bindings sorted by key.
- **R75.** The layers that take part in lookup in a buffer are, for `describe-mode`, those
  R26 consults there now: the layers enabled in the buffer whose `/STATE`, if any, is the
  current input state, and the context layers the nodes from the buffer's focus to the
  root bring; in R12's order.

### which-key

- **R60.** A key sequence is in progress when keys are pending, or when an evil operator
  waits for its motion, describe-key is not reading and `show_operator_state` is on. A
  count alone, `C-u` alone and a key waiting for a character are not in progress.
- **R61.** `which_key_status()` MUST compute nothing beyond reading fields. Its generation
  MUST increase after a key or command whenever a sequence is or was in progress, and
  whenever the settings change; it MUST NOT decrease. Its trigger MUST be `Never` when no
  sequence is in progress, `Now` after `which-key-show` until the sequence changes,
  `AfterMs(idle_delay_ms)` when which-key is enabled, and `Never` otherwise.
- **R62.** `which-key-show` with no sequence in progress MUST say "No key sequence in
  progress"; otherwise it MUST request the panel and keep the prefix argument and the
  pending operator.
- **R63.** `which_key()` MUST return `None` when no sequence is in progress, and otherwise
  list every chord that can follow the keys in progress, each resolved as dispatch would
  resolve the keys followed by it (R26, with R30's transient rule), so an entry's layer is
  the layer whose binding takes effect. With evil on, `ESC` MUST be left out after the first
  key. After an operator with no keys pending, only entries from `evil-operator-pending`
  and `evil-motion` are listed.
- **R64.** An entry for a command MUST describe it by the label its own layer gives the whole
  sequence, else the first line of its docstring, else its name. An entry for a prefix MUST
  carry the label of the first layer in lookup order that names it (else `+prefix`) and the
  number of commands reachable below it.
- **R65.** Entries MUST be sorted: `DEL`, `ESC`, `RET`, `SPC`, `TAB` first, then single
  characters in code point order, then `<f1>` to `<f12>` by number, then chords with
  modifiers (by their modifier prefix, then by the key under them in this same order), then
  the other named keys.
- **R66.** `which_key()` MUST be the only place the list is computed; typing that starts no
  sequence MUST compute nothing.

### Held keys

- **R70.** `repeats_held_key(chord)` MUST be true only when `key-repeat` is a repeat, no
  prompt is open, evil is on and not in insert state, the current buffer is not a web page
  and no terminal has the keyboard. The front end MUST then ignore the system's repeats of
  that key and send the chord again itself after `delay` and then every `interval` until
  the key comes up.
- **R71.** `held_key_repeat(chord, before)` MUST be `None` when the context (evil state,
  whether a prompt is open, current buffer) differs from `before`, the context of the first
  press, so a key that changed state (`V`, `:`, `ESC`) does not repeat.
- **R72.** `key-repeat` MUST accept `#f` (the system's repeat) or `(DELAY INTERVAL)` of two
  non-negative integers (milliseconds); an interval below 8 ms MUST be raised to 8 ms. Any
  other value of its type MUST be refused with `bad-input` ("key-repeat takes #f or
  (DELAY-MS INTERVAL-MS)"). `set-key-repeat` with no arguments MUST say the current repeat;
  with `"off"` or `#f` set `#f`; with two numbers (integers or numeric strings) set them;
  otherwise fail with `bad-input`. A front end's default (`set_default_key_repeat`) MUST
  change the setting's default, not its value.
- **R76.** `set-key-repeat` MUST read a string argument after trimming surrounding white
  space: `"off"` as `#f`, a decimal non-negative integer as that many milliseconds. A
  negative, fractional or non-numeric string MUST be refused with `bad-input` and leave the
  setting as it was.
- **R81.** The front end's own repeat MUST NOT catch up: when a repeat is due late (the
  editor thread was busy), it MUST send the chord once and schedule the next no sooner
  than half an interval later (`shell/src/held.rs` `HeldKey::due`). A held key MUST stop
  repeating when the window loses the keyboard, when the key's handler panicked, and when
  R71 says so; at most one key is held at a time (a new press ends the old one's repeat).
- **R82.** `key-repeat`'s `DELAY` MUST be 1 to 10000 ms and its `INTERVAL` 1 to 1000 ms, as
  `--key-repeat` takes them (spec/shell/app#R98, third round 2026-11-22); any other
  value MUST be refused with `bad-input` as R72 says and leave the setting as it was.

### Bounds

- **R77.** A key sequence that a binding, label, unbinding or remapping names (from Rust,
  Lisp or a use-package declaration) MUST have at most 64 chords; a longer one MUST be
  refused with `bad-key` ("a key sequence has at most 64 keys") and change nothing.
- **R78.** The pending keys MUST never hold more than 64 chords. While keys wait for a
  prefix keymap (R35), a chord that would make them longer MUST end the wait, clear them,
  set the message "KEYS is undefined" and return `Unbound`.
- **R79.** A walk through prefix keymaps and "under" bindings (lookup R26, binding R20,
  `where_is` R54, which-key R63, labels) MUST stop at depth 8 whatever the layers' shape,
  including a layer bound to itself or two layers bound to each other: past depth 8 the
  binding is an empty prefix for lookup and the binding call fails with `bad-key` ("a
  keymap reaches itself"); it MUST NOT recurse without bound or loop.
- **R80.** A label MUST be at most 200 characters (Unicode scalar values); a longer one MUST
  be cut to 200 when stored. A label or a docstring line shown by which-key or
  describe-key MUST have control characters (U+0000 to U+001F, U+007F to U+009F) and
  bidirectional overrides (U+202A to U+202E, U+2066 to U+2069) removed before it is drawn.

### Ordering and the pending keys

- **R83.** The pending keys, the prefix keymap wait (R35) and describe-key's reading MUST
  belong to the buffer they were typed in: when the current buffer or the selected window
  changes other than through the command the keys ran (a mouse click, a timer, a hook, a
  remote `open`, a process sentinel), they MUST be cleared, and the next chord MUST be
  looked up on its own in the new buffer.
- **R84.** Opening a prompt (any `Prompt`, owner-only or not, whoever opens it) while keys
  are pending MUST clear the pending keys and end describe-key's reading, so a chord typed
  next is the prompt's own and is not appended to a sequence typed before it appeared.
- **R85.** A prefix keymap wait (R35) MUST end, its keys dropped, when the Lisp runtime
  exits or restarts, when `reload-init` runs, and when the package's load is cancelled:
  only then, `C-g`, a question opening, or the load's end may end it. Keys MUST NOT stay
  captured (`Pending`) after the load can no longer report.
- **R86.** Keys MUST be dispatched strictly in the order the front end received them, one
  at a time, each to completion (`Ran`, `Failed`, `Unbound`, `Pending`, or a Lisp invoke
  handed back) before the next is looked up. A key typed while a Lisp command's invoke is
  within its budget MUST wait in the front end's queue and be dispatched after the invoke
  ends or goes to the background (spec/commands.md); it MUST NOT be dropped, and it MUST
  NOT be dispatched into the state the command started from.
- **R87.** `C-g` typed while keys are pending and the sequence does not bind `C-g` MUST
  clear the pending keys and the prefix argument, end any wait for a character or an
  operator's motion, and run no other command. A sequence that binds `C-g` below a
  prefix runs that binding.
- **R88.** An `Unbound` sequence (R34) MUST discard the prefix argument typed before it and
  any pending evil operator, as Emacs's undefined key does, and leave the buffer, point,
  mark and undo log as they were.
- **R89.** Keys fed through `take_replay_keys` (R35) MUST be dispatched before any key
  typed after the package loaded, and each MUST be held to R31 and R33 as if typed then:
  a replayed key MUST NOT answer a question that opened while the keys waited.

### Principals

- **R90.** A guarded package (a Lisp or Elisp package that is not an init file,
  spec/security/principals.md) MUST be able to bind, unbind, label and remap keys only in
  layers it defined (its modes' layers and their `/STATE` and `/localleader` layers, and
  layers it created with `define_layer`), and only to commands it defined. Binding from it
  in `global`, `override-global-map`, an evil layer, `universal-argument`, `minibuffer*`,
  `transient`, a context layer, another package's layer, or `buffer:ID`, or to a command
  it did not define, MUST fail with `not-allowed` ("PACKAGE may bind keys only in its own
  keymaps") and change nothing.
- **R91.** No principal other than owner code and native packages MUST be able to bind,
  unbind or remap `C-g`, `keyboard-quit`, `exit-minibuffer`, `minibuffer-keyboard-quit`,
  `y`, `n`, `RET` or `ESC` in any layer that takes part while an owner-only question is
  open (spec/security/grants-trust.md), so the keys that answer or refuse a grant always
  mean what they say.
- **R92.** The remote-control client's `keys` (spec/platform/remote-control.md R32 to R35)
  MUST go through `handle_key` with R31's delay, R33's checks and the lookup of R26 like
  typed keys, and MUST NOT bind, unbind, label or remap. A web page and a terminal program
  that have the keyboard (R30) receive chords and MUST NOT reach lookup, bindings or the
  pending keys of edom's layers except through their pass-through command's answer
  (the key comes back unhandled, spec/web/browser.md, spec/platform/terminals.md).

### Principals, second pass (2026-11-21)

- **R95.** A minor or major mode a guarded package defines MUST have as its layer a name
  that, resolved as R15 says, is no layer yet, or is a layer a mode of the same package
  already has. A mode whose layer names `global` (`#:keymap global-map`), an evil layer,
  a predefined or context layer, a native package's layer or one of its aliases
  (`dired-mode-map`, `vterm-mode-map`, `help-mode-map`), or a layer of another principal's
  mode (another package's `NAME-mode-map`, an init file's) MUST be refused with
  `not-allowed` ("PACKAGE may make keymaps only of its own") and define nothing: no mode,
  no command, no alias, no `/STATE` layer. So turning its mode on or off (R18) never
  enables or disables a layer it does not own, and R90's "its modes' layers" are its own.
- **R96.** R91's check MUST be made on the binding's key as R1 to R6 parse it, not on its
  spelling: a remapping of `keyboard-quit`, `exit-minibuffer` or
  `minibuffer-keyboard-quit` MUST be refused however it is written (`<remap>
  <exit-minibuffer>`, `[remap exit-minibuffer]`, with any surrounding white space), and
  so MUST every key sequence whose parsed chords are one of R91's answer keys.
- **R97.** A remapping a guarded package makes MUST name as its `FROM` only a command that
  package defined. A remapping applies wherever its layer takes part, above every binding
  of any precedence (R24), so a remapping of an owner's or edom's command from a layer
  enabled everywhere (a global minor mode's) would shadow `global`'s, evil's and the
  minibuffer's keys, which R90 forbids; it MUST be refused with `not-allowed` as R90 says.
- **R98.** While an owner-only prompt is open (a secret prompt among them,
  spec/security/principals.md#R23 to R27), a lookup in the minibuffer MUST NOT consult a
  layer that is a guarded package's (its modes' layers, their `/STATE` and
  `/localleader` layers, and what they reach through prefix keymaps) nor apply a
  remapping such a layer holds: a chord those layers would bind is looked up as if they
  did not exist, so a chord that types text types it into the prompt (R33). The keys the
  owner types for a question only he answers, and the characters of a secret, MUST NOT
  run a guarded package's command (spec/input/minibuffer.md#R86 is the secret's rule; this
  is its keymap half). `describe-key` and which-key in the minibuffer MUST show the lookup
  this rule makes.
- **R99.** A `bind-key`, `unbind-key` or `label-key` from the runtime that names no
  `package` is edom's own Lisp or the owner's (spec/security/principals.md#R5 reads a
  missing name as `(unknown)` for requests; for bindings the host takes it as the
  owner's). The runtime MUST name the package for every binding made while any package's
  code runs (`binding-package`, `lisp/runtime/client.rkt`), including from its commands,
  hooks, timers and mode bodies, so that only code outside every package binds as the
  owner.
- **R100.** R83 MUST hold for a change of the selected window as for a change of the
  current buffer: selecting another window on the same buffer (a mouse click, `M-h`) while
  keys are pending MUST clear them, end a prefix keymap wait and end describe-key's
  reading.

### Hardening, third pass (2026-11-22)

- **R101.** A key MUST be dispatched only to the frame whose window has the keyboard.
  While a prompt is open the editor refuses to change frames (spec/core/windows.md#R50),
  so the window the owner clicked and types in can differ from the editor's focused frame,
  whose minibuffer holds the prompt. A key event from a window whose frame is not the
  editor's focused frame MUST NOT be dispatched: the front end MUST drop it, raise the
  focused frame's window (the prompt's) and say `A prompt is open in another window`. A key
  typed in one window MUST never answer, edit or accept a prompt drawn in another
  (spec/input/minibuffer.md#R96).
- **R102.** R31's delay for an owner-only question, and spec/input/minibuffer.md#R76's for
  a prompt the owner did not ask for, MUST count from when the prompt could first be seen,
  not from its opening: when edom becomes the active application, when the prompt's window
  gets the keyboard, and when that window stops being occluded or minimised while such a
  prompt is open, the delay MUST start again (editor's monotonic clock). A question that
  opened while the owner was in another application (a package's grant question from a
  timer, a trust question after a background visit) MUST NOT be answered by the first keys
  he types on coming back (`yy`, `n`, `RET` meant for the buffer).
- **R103.** The front end's own repeat of a held key (R70, R81) MUST stop when the system
  is about to sleep, the screens sleep or lock, the login session is switched away, or the
  key's window becomes occluded or minimised: a key-up the front end is not told of MUST
  NOT leave a key repeating (a held `x` in normal state deletes a character per interval
  until the next key). It SHOULD also stop when the system's own repeats of that key
  (which it ignores, R70) stop arriving while the system's key repeat is on.

### Hardening, fourth pass (2026-11-22)

Text the system types:

- **R104.** Text macOS hands an application other than as key events (Dictation, the
  Character Viewer's emoji and symbols, the accent menu of a held letter, AutoFill and the
  Passwords app's fill, Writing Tools' replacements) arrives through `NSTextInputClient`'s
  `insertText:`, which winit passes on only with its IME on (R106 says when). Such text
  MUST either be inserted into the focused buffer as typing is (one transaction, source
  `native`, for the owner, through the input method hooks of R31 when one is on, never into
  another frame than the one with the keyboard, R101) or be refused with `System text input
  is not supported here` in the echo area. It MUST NOT be dropped without a word (D-IME1).
- **R105.** A dead key followed by a key (the U.S. International layout's `'` then `e`;
  German's `^` then `a`) MUST give, as one chord sequence, either the character the layout
  composes (`é`, `â`) or the dead key's own character and then the second key's, the way the
  layout gives them when the second key does not combine. It MUST NOT give the second
  character alone, silently losing the accent (unsure: D-IME2).

### Text the system types (2026-11-24)

- **R106.** *When the system's input methods are on.* The shell MUST turn winit's IME on in
  its windows exactly while `Editor::system_text_taken` holds, checked after everything the
  engine does: a terminal has the keyboard (its program gets keys), or the current buffer
  (a prompt's included) is typed into (evil's insert state, or evil off) and is neither a
  web page nor a terminal, and no keys are pending. Elsewhere (normal and visual state, a
  page edom has the keyboard of) it is off, so a held letter repeats rather than opening
  the accent menu. A window opened later takes the same state. While it is on, the input
  methods are told where the cursor was last drawn (`set_ime_cursor_area`).
- **R107.** *Where committed text goes.* Text the system commits (`Ime::Commit`, or kept by
  R110) where R106 holds goes to the program of a terminal with the keyboard as the UTF-8
  bytes typing it would send (a line feed as the carriage return of `RET`); anywhere else
  it is handed back as the chords that type it (`RET` for a line feed, `TAB`, `SPC`, a
  character chord for every other character; other control characters dropped), which the
  shell sends one by one through its key path (`on_chord`), so that input methods,
  self-insert remaps, keyboard macros and Lisp commands see them as typing. At most
  65,536 characters of one commit are taken. A commit from a window other than the
  focused frame's is refused as a key would be (R101).
- **R108.** *Never read as commands.* Where R106 does not hold (normal state, keys
  pending, a page edom has the keyboard of), committed text MUST be refused with `System
  text input is not supported here` in the echo area and change nothing: dictated "dd"
  deletes no line. A page whose field has the keyboard has its view as first responder,
  and WebKit takes such text itself.
- **R109.** *Marked text.* While the system composes (`Ime::Preedit`) the marked text MUST
  be shown in the echo area as `Composing: TEXT`, not put in the buffer, and cleared when
  the composition ends. A composition that starts as just the character of the key still
  held down, over that character just typed (before point in the buffer, or in a terminal
  with the keyboard), is that letter's accent menu: its commit MUST replace the letter
  (`DEL`, or byte 127 to the program, before the chosen text), not follow it.
- **R110.** *Text with no key press.* Text inserted into a window's view with no marked
  text and outside a key press (the Character Viewer's emoji and symbols; Dictation when it
  does not compose first) MUST reach R107 or R108 whether or not the IME is on: winit drops
  it, so the glue (`edom_webview::keep_system_text`) has the view class's
  `insertText:replacementRange:` and `keyDown:` call winit's own except for such text,
  which it keeps (at most 64 texts until the loop takes them) and wakes the loop for.

### Eighth pass: system text (2026-11-24)

- **R111.** *Not while a secret is typed.* While a secret prompt is open
  (spec/input/minibuffer.md's `secret` kind), the terminal with the keyboard reads a
  password (spec/platform/terminals.md#R171) or a page's secret field has the keys, the
  system's input methods MUST be off (R106 does not hold), as AppKit keeps them off in an
  `NSSecureTextField`: no marked text MAY be shown (R109's `Composing: TEXT` would draw
  the secret in the echo area, and spec/shell/app.md#R119 would have VoiceOver say it),
  and text the system commits or inserts there (Dictation, which sends what is said to be
  recognised, the Character Viewer, an accent picked from a held letter's menu) MUST be
  refused as R108 says. An input method's own memory of what was typed (a learning
  dictionary, Dictation's) then never holds the secret.
- **R112.** *One commit, one place.* The chords R107 makes of one commit MUST be typed
  only while R106 still holds in the buffer (or prompt) that was current when the commit
  came: once a chord leaves it (a `RET` that accepts a prompt, a key that leaves insert
  state or changes buffer), the rest MUST be dropped and the echo area say how many
  characters were not typed. Dictated "foo, new line, bar" into `M-x` runs no command
  `foo` and then types `b`, `a`, `r` as normal-state commands.
- **R113.** *Typed into means self-inserting.* With evil off, a buffer is typed into for
  R106 only where a printable chord is bound to `self-insert-command` (or a remap of it);
  in a buffer whose mode binds letters to commands (dired, magit's and majutsu's views,
  `*Help*`, agda's information buffer, any `special-mode`), text the system types MUST be
  refused as in normal state (R108), so that a dictated or inserted `k` or `x` runs no
  command there.

### Ninth pass: system text (2026-11-24)

- **R114.** *Every character, not only letters.* R113's test MUST hold for every chord a
  commit makes, not only its letters and digits: a punctuation mark, a symbol or a space
  bound in that buffer to a command other than `self-insert-command` (a mode's `?`, `<`,
  `,`, `SPC`) MUST make the whole commit refused as R108 says, and a commit's `TAB` or
  `RET` outside a prompt MUST be typed only where it inserts (a tab, a line break) and
  otherwise dropped, saying so, as R112 drops a prompt's line break.

## 5. State and persistence

In memory: the layers (R11), their aliases, the copies kept before the Lisp's first change
(R25), the pending keys, the describe-key reading flag, the wait for a prefix keymap, the
keys to replay, which-key's settings, generation and request flags, and the localleader
layers made. Nothing in this part is written to disk; `key-repeat` and the leader settings
persist only as init file lines (`setopt`) and as the session's settings
(spec/settings-hooks-modes.md).

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `bad-key` | `bad key: "TEXT": repeated modifier`, `...: empty key`, `...: unknown key name`, `bad key: empty key sequence` | R1 to R3 |
| `bad-key` | `"KEY": a vector key is [remap COMMAND]`, `"KEY": a remapping is <remap> <COMMAND>` | R6 |
| `bad-key` | `empty key sequence` | binding an empty sequence from Rust |
| `bad-key` | `digit-argument needs a digit key` | `digit-argument` run by a key that is not a digit |
| `unknown-layer` | `no keymap layer "NAME"` | R14 |
| `unknown-layer` | `no keymap layer "BASE" for the localleader map "LAYER"` | R40 |
| `unknown-buffer` | `no buffer ID` | R14 |
| `unknown-command` | (from command dispatch) | a key bound to an undefined command is pressed (R21) |
| `bad-input` | as R72 | `key-repeat`, `set-key-repeat` |
| message | `KEYS is undefined` | R34, R50 |
| message | `package P has loaded but made no keymap L` | R35 |
| `bad-key` | `a key sequence has at most 64 keys` | R77 |
| `bad-key` | `a keymap reaches itself` | R79 |
| `bad-input` | as R72 | R82 (a delay or interval above 10000 ms) |
| `not-allowed` | `PACKAGE may bind keys only in its own keymaps` | R90, R96, R97 |
| `not-allowed` | `PACKAGE may make keymaps only of its own` | R95 |

After every error above, the layers, the pending keys and the prefix argument MUST be as
they were before the call, except that R78's and R88's cases clear the pending keys.

A binding the core refuses from Lisp is said in *Messages* with the form's file and line
(decision 0126); that is the runtime's, outside this part.

## 7. Security

Lookup acts for the user; it grants nothing. Key strings from Lisp and packages are
untrusted and bounded by R1 to R6; trie walks through prefix keymaps are bounded at 8
layers (a layer that reaches itself ends there). R31's 500 ms delay keeps keys typed as a
question only the owner answers appears from answering it (SEC-0086). A prefix keymap that
a package brings does not load an untrusted package: the package's trust question comes
first and takes the keys (R35, spec of use-package).

By attacker (docs/threat-model.md):

- **A guarded package** binds only in its own keymaps and to its own commands (R90); it
  cannot shadow `global`, evil's or the minibuffer's keys, put an owner command or an
  `external` one under a key the user types, or change the keys that answer a grant
  (R91, R96). It cannot borrow another's layer through its mode's `#:keymap` (R95), shadow
  others' commands by remapping them (R97), or see the keys the owner types into an
  owner-only or secret prompt (R98). Its key strings and labels are bounded (R77, R80)
  and cleaned (R80). Its timers and hooks cannot leave keys captured (R83 to R85).
- **The remote-control client** types only through `handle_key` (R92), held to R31's
  delay, to spec/platform/remote-control.md R33's checks and to the prompts it opened
  (spec/security/principals.md); it binds nothing.
- **A web page or a terminal program** with the keyboard gets chords through R30's
  pass-through and nothing else of lookup (R92); it cannot see the pending keys or which
  layer answered.

The tests of R90, R91 and R95 to R98 make the package's requests inside the core
(`lisp_mode`, `lisp_bind`, the principal named by the test), not through the Lisp host
that decides whose a request is; those of R111 and R112 drive the editor's half of the
system-text path and copy the shell's loop instead of running it (D-IME8).

## 8. Performance

Lookup, `pick` and the walk do not allocate (`Keymaps::lookup_ranked` reads only). Typing
that starts no sequence costs which-key two tests and no computation (R66). Lookup runs on
the editor thread within the keystroke budget measured by the latency bench
(`docs/design/measurements.md`, keystroke-to-pixel p99 target 8 ms); no bench isolates
lookup alone.

- **R93.** `handle_key` MUST return within 1 ms on the editor thread (editor's monotonic
  clock, release build) for a native command that does not itself do more, with 500
  layers defined and 10000 bindings among them; lookup's cost MUST grow at most linearly
  in the number of layers that take part and in the sequence's length. `handle_key` MUST
  NOT wait for the Lisp runtime: a Lisp command is handed back (`Remote`) and waited for
  by the session within its budget (spec/commands.md).
- **R94.** `which_key()` MUST return within 5 ms for a prefix with 1000 continuations, and
  MUST be computed only when the front end asks after the trigger (R61, R66).

## 9. Conformance

| Rule | Test |
|---|---|
| R1, R2, R3 | `protocol/src/key.rs::tests::rejects_bad_keys`, `protocol/src/key.rs::tests::parses_documented_examples` |
| R4 | `protocol/src/key.rs::tests::shift_folds_into_letters`, `protocol/src/key.rs::tests::space_normalises_to_spc` |
| R5 | `protocol/src/key.rs::tests::canonical_strings_roundtrip`, `protocol/src/key.rs::tests::modifiers_print_in_canonical_order` |
| R6, R24 | `core/src/keymap.rs::tests::remapping_runs_another_command_where_the_layer_applies`, `core/tests/use_package_keywords.rs::prefix_maps_and_remaps_of_a_declaration` |
| R7 | `protocol/src/key.rs::tests::text_is_only_for_unmodified_printables` |
| R8, R9, R10 | `shell/src/keys.rs::tests::translation_table`, `engine/src/keys.rs::tests::parts_become_chords`, `shell/src/keys.rs::tests::chords_round_trip_through_the_key_syntax` |
| R11, R12, R14 | `core/tests/editor.rs::layers_are_created_at_runtime_with_explicit_precedence`, `core/src/keymap.rs::tests::precedence_is_explicit_and_ties_go_to_the_newer_layer`, `core/src/keymap.rs::tests::unknown_layers_are_errors` |
| R13 | `core/tests/editor.rs::a_buffer_layer_shadows_global_in_that_buffer_only`, `core/tests/files.rs::killing_an_unmodified_buffer_removes_its_node_and_layer` |
| R15, R16 | `core/tests/hooks_modes.rs::emacs_names_of_keymaps_name_their_layers`, the distribution's emacs_names_of_keymaps_bind_and_refused_registrations_are_said |
| R17, R29 | `core/tests/special_and_yank.rs::a_modes_state_layers_are_on_with_it_and_its_own_win_over_its_parents`, `core/tests/emacs_pieces.rs::a_mode_derives_its_language_layers_and_hooks_from_its_parents`, `core/tests/special_and_yank.rs::a_derived_modes_keys_beat_its_parents_whatever_the_order_of_definition` |
| R18 | `core/tests/hooks_modes.rs::a_minor_modes_keymap_beats_the_major_modes_and_its_state_layers_beat_evils`, `tests/integration/tests/hooks_modes.rs::a_minor_modes_keymap_has_layers_for_evils_states_above_evils_keys` |
| R19 | `core/src/keymap.rs::tests::the_newest_binding_wins_within_a_layer`, `core/src/keymap.rs::tests::sequences_resolve_through_the_trie` |
| R20, R23 | `core/src/keymap.rs::tests::a_key_bound_to_a_layer_reaches_its_bindings`, `core/src/keymap.rs::tests::a_key_bound_below_a_prefix_of_a_layer_reaches_what_is_under_it`, `core/src/keymap.rs::tests::a_key_bound_to_a_missing_layer_is_an_empty_prefix_until_it_comes` |
| R21 | `core/tests/editor.rs::bindings_resolve_at_lookup_time` |
| R22 | `core/src/keymap.rs::tests::unbind_prunes_empty_prefixes` |
| R25 | `tests/integration/tests/owner_config.rs::reload_init_leaves_no_stale_keys_and_puts_edoms_back` |
| R26, R27 | `core/src/keymap/model_tests.rs::keymaps_resolve_every_sequence_as_the_model_does`, `core/src/keymap.rs::tests::higher_layers_shadow_lower_ones`, `core/src/keymap.rs::tests::prefixes_and_commands_shadow_across_layers`, `core/tests/focus.rs::lookup_walks_from_the_focus_to_the_root`, `core/tests/focus.rs::state_specific_context_layers_follow_the_input_state` |
| R28 | `core/tests/evil.rs::interactive_describe_key_reads_through_operators` (the `SPC h k C-u` case) |
| R30 | `core/tests/terminal.rs::describe_key_in_insert_state_names_the_pass_through_command`, `core/tests/windows.rs::meta_h_j_k_l_are_kept_by_the_terminal_and_page_insert_layers` |
| R31 | `core/tests/editor.rs::keys_typed_as_a_security_question_appears_do_not_answer_it` |
| R32, R34 | `core/tests/editor.rs::prefix_keys_work_across_layers`, `core/src/editor.rs::tests::prefix_keys_wait_and_remote_commands_are_handed_back`, `core/src/editor.rs::tests::unbound_sequences_are_reported` |
| R33 | `core/tests/editor.rs::a_buffer_layer_shadows_global_in_that_buffer_only`, `core/tests/evil.rs::insert_state_keeps_the_emacs_and_lisp_bindings` |
| R34 (C-h) | `core/tests/which_key.rs::help_after_a_prefix_shows_the_panel_and_the_sequence_goes_on` |
| R35 | `core/tests/use_package_keywords.rs::a_bind_keymap_key_loads_the_package_and_the_keys_are_read_in_its_keymap`, `core/tests/use_package_keywords.rs::keys_waiting_for_a_keymap_stop_at_c_g_and_at_a_question` |
| R36 | `core/tests/evil.rs::each_state_enables_its_layers` |
| R37, R38 | `core/tests/emacs_keys.rs::the_leader_key_can_be_another`, the distribution's the_leader_map_reaches_existing_commands |
| R39 | `core/tests/emacs_keys.rs::the_leader_is_under_c_c_space_without_evil`, `core/tests/terminal.rs::ctrl_c_space_and_ctrl_c_w_reach_the_leader_from_insert_state` |
| R40, R41 | `core/tests/emacs_keys.rs::a_modes_localleader_map_is_under_spc_m`, `lisp/control/tests/control-test.rkt::"localleader binds in a mode's localleader map; evil-mode runs the mode (0142, 0143)"` |
| R42 | `core/tests/editor.rs::keys_reserved_for_lisp_commands_are_free`, `core/tests/emacs_keys.rs::no_default_binds_c_c_and_a_letter` |
| R43 | `core/tests/which_key.rs::the_leader_groups_have_edoms_names` |
| R45 | `lisp/control/tests/control-test.rkt::"keymaps by Emacs's names, and evil-define-key"` |
| R50, R51 | `core/tests/editor.rs::a_buffer_layer_shadows_global_in_that_buffer_only`, `core/tests/evil.rs::interactive_describe_key_reads_through_operators`, `core/tests/help.rs::describe_key_shows_help_in_another_window_whose_links_are_followed_and_q_quits`, `core/tests/grants.rs::describe_key_says_when_a_command_claims_another_file`, `tests/integration/tests/lisp.rs::describe_key_reports_binding_command_effect_and_source`, `core/src/editor.rs::tests::describe_key_reports_binding_command_effect_and_source` |
| R52 | `core/tests/help.rs::describe_key_briefly_answers_in_one_line` |
| R53 | `core/tests/editor.rs::a_buffer_layer_shadows_global_in_that_buffer_only`, `core/tests/editor.rs::layers_are_created_at_runtime_with_explicit_precedence` |
| R54, R55 | `core/tests/minibuffer.rs::where_is_reports_the_keys_of_a_command_in_every_layer`, `core/src/keymap.rs::tests::bindings_can_be_listed` |
| R56, R75 | `core/tests/help.rs::describe_mode_lists_the_layers`, `core/tests/help.rs::describe_mode_lists_the_layers_of_the_current_state_only` |
| R60, R61, R62 | `core/tests/which_key.rs::the_generation_changes_with_the_sequence`, `core/tests/which_key.rs::settings_are_held_by_the_editor`, `core/tests/which_key.rs::help_after_a_prefix_shows_the_panel_and_the_sequence_goes_on` |
| R63, R64 | `core/tests/which_key.rs::every_listed_key_does_what_its_entry_says`, `core/tests/which_key.rs::shadowing_is_the_lookups`, `core/tests/which_key.rs::prefixes_can_be_named_from_native_code` |
| R65 | `core/tests/which_key.rs::entries_are_in_which_keys_key_order` |
| R66 | `core/tests/which_key.rs::typing_computes_nothing_and_leaves_the_generation_alone` |
| R70 | `core/tests/key_repeat.rs::edom_repeats_held_keys_outside_insert_state_only` |
| R71 | `core/tests/key_repeat.rs::a_key_that_changed_the_state_or_closed_a_prompt_is_not_repeated` |
| R72 | `core/tests/key_repeat.rs::the_setting_comes_from_a_command_and_a_default_does_not_override_it` |
| R73 | `core/tests/special_and_yank.rs::a_derived_modes_keys_beat_its_parents_whatever_the_order_of_definition` |
| R74 | `shell/src/keys.rs::tests::the_system_input_methods_follow_the_editor` |
| R76 | `core/tests/key_repeat.rs::set_key_repeat_reads_trimmed_numeric_strings_and_refuses_negative_ones` |

Rules no test checks yet:

- R6's rejection messages for malformed remap keys (`[remap a b]`, `<remap> kill-line`).
- R14 for labelling (`label-key`) in a missing layer.
- R20's depth limit of 8 (a layer that reaches itself through its own keys).
- R44 (binding in an `evil-` layer from Lisp installs evil).
- R54's rule that "under" bindings are not followed (the leader's alternative key not
  listed again) and its de-duplication of remapped commands' keys.
- R75's context layers (`page`, `role:link`, a package's focus layer) in `describe-mode`.
- R61's `Never` when which-key is off and nobody asked is checked only through
  `settings_are_held_by_the_editor`; `which-key-mode`'s message is unchecked.

### Rules added in the hardening pass

| Rule | Test |
|---|---|
| R81 | `shell/src/held.rs::tests::a_late_wake_up_sends_one_repeat_not_a_burst`, `shell/src/held.rs::tests::the_repeat_stops_when_the_editor_no_longer_wants_it` |
| R77 | `core/src/keymap.rs::tests::a_key_sequence_has_at_most_64_keys` |
| R78 | `core/tests/use_package_keywords.rs::keys_waiting_for_a_keymap_stop_at_64` (the wait; dispatch's own bound is unreachable while R77 holds) |
| R79 | `core/src/keymap.rs::tests::binding_through_a_layer_that_reaches_itself_fails_past_depth_8` (binding, unbinding, labels; lookup's bound: `a_key_bound_to_a_missing_layer_is_an_empty_prefix_until_it_comes`) |
| R80 | `core/src/keymap.rs::tests::a_label_is_cut_to_200_characters_and_loses_control_and_bidi_characters` (labels are cleaned when stored; docstring lines unchecked) |
| R82 | `core/tests/key_repeat.rs::a_delay_or_interval_past_ten_seconds_is_refused` |
| R83 | `core/tests/editor.rs::keys_pending_end_when_something_else_changes_the_buffer` |
| R84 | `core/tests/editor.rs::a_prompt_the_owner_did_not_open_ignores_keys_typed_as_it_appears`, `core/tests/editor.rs::a_prompt_opening_ends_the_keys_pending` |
| R85 | `core/tests/use_package_keywords.rs::keys_waiting_for_a_keymap_stop_at_c_g_and_at_a_question` (C-g and a question only), `core/tests/use_package_keywords.rs::keys_waiting_for_a_keymap_are_dropped_when_the_runtime_goes`, `reload-init` |
| R92 | `tests/integration/tests/remote_control.rs::a_client_does_not_type_into_the_owners_prompt`, `tests/integration/tests/remote_control.rs::keys_accept_a_prompt_they_opened_and_ask_about_what_it_runs` |

| R90 | `core/tests/principals.rs::a_guarded_package_binds_only_in_its_own_keymaps_to_its_own_commands` (the core's check), `lisp/runtime/tests/wire-test.rkt` (the runtime names the package; no end-to-end test through the host) |
| R91 | `core/tests/principals.rs::a_guarded_package_binds_only_in_its_own_keymaps_to_its_own_commands` (guarded packages; its remap case is spelled `<remap> keyboard-quit`, which is no valid key, so the test passes without checking a remapping R6 accepts: R96) |

Untested: R85 (`reload-init`), R86, R87, R88, R89, R93, R94. R86 holds by construction of
the session's key path (`lisp-host/src/session.rs` `Session::key` blocks until the invoke
ends or goes to the background); no test types during an invoke.

### Rules added in the second hardening pass (2026-11-21)

| R95 | `core/tests/principals.rs::a_guarded_mode_borrows_no_layer_that_is_not_its_own` |
| R96, R97 | `core/tests/principals.rs::a_guarded_package_remaps_only_its_own_commands_however_the_remap_is_written` |
| R98 | `core/tests/principals.rs::a_guarded_packages_layer_takes_no_part_in_a_secret_prompt` |

Untested: R99, R100.

### Rules added in the third hardening pass (2026-11-22)

| Rule | Test |
|---|---|
| R101 | `shell/src/app.rs::tests::a_key_typed_in_another_frames_window_is_dropped_while_a_prompt_holds_the_keyboard` (the decision; the raise of the prompt's window unchecked) |
| R102 | `core/tests/editor.rs::the_typed_ahead_delay_counts_from_when_the_question_is_first_seen` (the restart; the shell's calls at `Focused(true)` and `Occluded(false)` unchecked) |
| R103 | `shell/src/held.rs::tests::the_repeat_stops_when_the_systems_own_repeats_stop_arriving` (the SHOULD; sleep, lock and session switch observed only through it, and `Occluded(true)` unchecked) |
| R104 | `core/tests/system_text.rs::in_normal_state_system_text_is_refused_not_run`, `core/tests/system_text.rs::in_insert_state_system_text_is_typed`, `shell/tests/web.rs::text_the_system_inserts_is_typed_in_insert_state_and_refused_in_normal_state` (windowed; Dictation and the accent menu themselves unchecked: D-IME1) |
| R106 | `core/tests/system_text.rs::in_normal_state_system_text_is_refused_not_run`, `core/tests/system_text.rs::in_insert_state_system_text_is_typed`, `shell/src/keys.rs::tests::the_system_input_methods_follow_the_editor` (the editor's answer; winit's IME itself unchecked) |
| R107 | `core/tests/system_text.rs::in_insert_state_system_text_is_typed`, `core/tests/terminal.rs::system_text_goes_to_the_program_of_the_terminal_with_the_keyboard` |
| R108 | `core/tests/system_text.rs::in_normal_state_system_text_is_refused_not_run`, `shell/tests/web.rs::text_the_system_inserts_is_typed_in_insert_state_and_refused_in_normal_state` |
| R109 | `core/tests/system_text.rs::the_accent_chosen_for_a_held_letter_replaces_the_letter`, `core/tests/system_text.rs::a_composition_not_over_the_held_letter_replaces_nothing` (the editor's side; what AppKit sends for a held key unchecked: D-IME1) |
| R110 | `shell/tests/web.rs::text_the_system_inserts_is_typed_in_insert_state_and_refused_in_normal_state` (windowed) |
| R105 | Untested (no layout with dead keys is driven by a test: D-IME2). |
| R111 | `core/tests/system_text.rs::nothing_the_system_types_reaches_a_secret_prompt` (a secret prompt; the terminal's and the page's cases share `system_secret_has_keys`, untested apart) |
| R112 | `core/tests/system_text.rs::one_commit_is_typed_into_one_place` |
| R113 | `core/tests/system_text.rs::system_text_does_not_run_letter_commands` |
| R114 | `core/tests/system_text.rs::system_text_runs_no_mark_or_line_break_command`, `shell/src/app.rs::system_text_tests::the_apps_loop_types_one_commit_into_one_place` |

### Regressions

Each past bug and the rule that would catch it again:

- Derived modes' keys depended on the order the modes were defined (49f3745c): R29, R73.
- Keys typed as an owner-only question appeared answered it (b9680c86, SEC-0086): R31;
  replayed keys answering a question that opened while they waited: R89.
- `C-c` and a letter bound by edom (6b84c958, decision 0146): R42.
- A key bound below a prefix of a layer went to the wrong layer (ed1c53c4): R20.
- A remote client typing into the owner's open prompt (a13b804a, SEC-0104): R92, with
  spec/platform/remote-control.md R33.
- `M-RET` in a file prompt reported as another command (549fa2c5): spec/minibuffer.md.
- ESC on a page taking the page's focus (60cf1c73, WV-0062): spec/evil.md.

### Tests to tag

These tests check a rule of this file but carry no `spec: input/keymaps#Rn` comment (test file: test (rules)):

- `core/src/editor.rs`: `prefix_keys_wait_and_remote_commands_are_handed_back` (R32, R34), `unbound_sequences_are_reported` (R32, R34), `describe_key_reports_binding_command_effect_and_source` (R50, R51).
- `core/src/keymap.rs`: `remapping_runs_another_command_where_the_layer_applies` (R6, R24), `precedence_is_explicit_and_ties_go_to_the_newer_layer` (R11, R12, R14), `unknown_layers_are_errors` (R11, R12, R14), `the_newest_binding_wins_within_a_layer` (R19), `sequences_resolve_through_the_trie` (R19), `a_key_bound_to_a_layer_reaches_its_bindings` (R20, R23), `a_key_bound_below_a_prefix_of_a_layer_reaches_what_is_under_it` (R20, R23), `a_key_bound_to_a_missing_layer_is_an_empty_prefix_until_it_comes` (R20, R23), `unbind_prunes_empty_prefixes` (R22), `higher_layers_shadow_lower_ones` (R26, R27), `prefixes_and_commands_shadow_across_layers` (R26, R27), `bindings_can_be_listed` (R54, R55).
- `core/src/keymap/model_tests.rs`: `keymaps_resolve_every_sequence_as_the_model_does` (R26, R27).
- `core/tests/editor.rs`: `layers_are_created_at_runtime_with_explicit_precedence` (R11, R12, R14), `a_buffer_layer_shadows_global_in_that_buffer_only` (R13), `bindings_resolve_at_lookup_time` (R21), `keys_typed_as_a_security_question_appears_do_not_answer_it` (R31), `prefix_keys_work_across_layers` (R32, R34), `a_buffer_layer_shadows_global_in_that_buffer_only` (R33), `keys_reserved_for_lisp_commands_are_free` (R42), `a_buffer_layer_shadows_global_in_that_buffer_only` (R50, R51), `a_buffer_layer_shadows_global_in_that_buffer_only` (R53), `layers_are_created_at_runtime_with_explicit_precedence` (R53).
- `core/tests/emacs_keys.rs`: `the_leader_key_can_be_another` (R37, R38), `the_leader_is_under_c_c_space_without_evil` (R39), `a_modes_localleader_map_is_under_spc_m` (R40, R41), `no_default_binds_c_c_and_a_letter` (R42).
- `core/tests/emacs_pieces.rs`: `a_mode_derives_its_language_layers_and_hooks_from_its_parents` (R17, R29).
- `core/tests/evil.rs`: `interactive_describe_key_reads_through_operators` (R28), `insert_state_keeps_the_emacs_and_lisp_bindings` (R33), `each_state_enables_its_layers` (R36), the distribution's the_leader_map_reaches_existing_commands (R37, R38), `interactive_describe_key_reads_through_operators` (R50, R51).
- `core/tests/files.rs`: `killing_an_unmodified_buffer_removes_its_node_and_layer` (R13).
- `core/tests/focus.rs`: `lookup_walks_from_the_focus_to_the_root` (R26, R27), `state_specific_context_layers_follow_the_input_state` (R26, R27).
- `core/tests/grants.rs`: `describe_key_says_when_a_command_claims_another_file` (R50, R51).
- `core/tests/help.rs`: `describe_key_shows_help_in_another_window_whose_links_are_followed_and_q_quits` (R50, R51), `describe_key_briefly_answers_in_one_line` (R52), `describe_mode_lists_the_layers` (R56, R75).
- `core/tests/hooks_modes.rs`: `emacs_names_of_keymaps_name_their_layers` (R15, R16), `a_minor_modes_keymap_beats_the_major_modes_and_its_state_layers_beat_evils` (R18).
- `core/tests/key_repeat.rs`: `edom_repeats_held_keys_outside_insert_state_only` (R70), `a_key_that_changed_the_state_or_closed_a_prompt_is_not_repeated` (R71), `the_setting_comes_from_a_command_and_a_default_does_not_override_it` (R72).
- `core/tests/minibuffer.rs`: `where_is_reports_the_keys_of_a_command_in_every_layer` (R54, R55).
- `core/tests/special_and_yank.rs`: `a_modes_state_layers_are_on_with_it_and_its_own_win_over_its_parents` (R17, R29).
- `core/tests/terminal.rs`: `describe_key_in_insert_state_names_the_pass_through_command` (R30), `ctrl_c_space_and_ctrl_c_w_reach_the_leader_from_insert_state` (R39).
- `core/tests/use_package_keywords.rs`: `prefix_maps_and_remaps_of_a_declaration` (R6, R24), `a_bind_keymap_key_loads_the_package_and_the_keys_are_read_in_its_keymap` (R35), `keys_waiting_for_a_keymap_stop_at_c_g_and_at_a_question` (R35).
- `core/tests/which_key.rs`: `help_after_a_prefix_shows_the_panel_and_the_sequence_goes_on` (R34 (C-h)), `the_leader_groups_have_edoms_names` (R43), `the_generation_changes_with_the_sequence` (R60, R61, R62), `settings_are_held_by_the_editor` (R60, R61, R62), `help_after_a_prefix_shows_the_panel_and_the_sequence_goes_on` (R60, R61, R62), `every_listed_key_does_what_its_entry_says` (R63, R64), `shadowing_is_the_lookups` (R63, R64), `prefixes_can_be_named_from_native_code` (R63, R64), `entries_are_in_which_keys_key_order` (R65), `typing_computes_nothing_and_leaves_the_generation_alone` (R66).
- `core/tests/windows.rs`: `meta_h_j_k_l_are_kept_by_the_terminal_and_page_insert_layers` (R30).
- `engine/src/keys.rs`: `parts_become_chords` (R8, R9, R10).
- `lisp/control/tests/control-test.rkt`: `"localleader binds in a mode's localleader map; evil-mode runs the mode (0142, 0143)"` (R40, R41), `"keymaps by Emacs's names, and evil-define-key"` (R45).
- `protocol/src/key.rs`: `rejects_bad_keys` (R1, R2, R3), `parses_documented_examples` (R1, R2, R3), `shift_folds_into_letters` (R4), `space_normalises_to_spc` (R4), `canonical_strings_roundtrip` (R5), `modifiers_print_in_canonical_order` (R5), `text_is_only_for_unmodified_printables` (R7).
- `shell/src/keys.rs`: `translation_table` (R8, R9, R10), `chords_round_trip_through_the_key_syntax` (R8, R9, R10).
- `tests/integration/tests/hooks_modes.rs`: the distribution's emacs_names_of_keymaps_bind_and_refused_registrations_are_said (R15, R16), `a_minor_modes_keymap_has_layers_for_evils_states_above_evils_keys` (R18).
- `tests/integration/tests/lisp.rs`: `describe_key_reports_binding_command_effect_and_source` (R50, R51).
- `tests/integration/tests/owner_config.rs`: `reload_init_leaves_no_stale_keys_and_puts_edoms_back` (R25).

## 10. Divergences

- **Key sequences (R77)** Resolved: `KeySeq::from_str` and the keymaps' bind, unbind and
  label refuse more than 64 chords (`KEY_SEQ_MAX`).
- **The prefix keymap wait (R78, R85)** Resolved: the wait ends at 65 keys, and
  `Editor::lisp_runtime_gone` (called by the host when the connection ends and by
  `forget_lisp`) drops it.
- **Binding past depth 8 (R79)** Resolved: `binding_place` fails with `a keymap reaches
  itself`.
- **Labels (R80)** Resolved: a label is stored without control characters and bidirectional
  overrides, cut to 200 characters.
- **`key-repeat` (R82)** Resolved: each value is at most 10000 ms.
- **The pending keys (R83, R84)** Resolved: `set_current` clears them, the wait and
  describe-key's reading when another buffer (a prompt's included) becomes current.
- **Resolved (security round 2): guarded packages bound anywhere (R90, R91).** The
  runtime names the package whose code binds (`bind-key`, `unbind-key`, `label-key`'s
  `package`), and the host refuses a guarded one outside its modes' layers, to a command
  not its own, or on the keys that answer the owner's questions
  (`Editor::package_may_bind`). A layer created with `define_layer` is not yet counted as
  the package's own (only its modes' layers are).
- **Second pass (2026-11-21): a guarded mode borrows any layer (R95).** Resolved (security round 3, SEC-0133), reproduced: `define_lisp_mode` and `define_lisp_major_mode` refuse a guarded package's layer that is reserved, or exists and is not one of its modes' (`Editor::package_may_own_layer`). Tested: `core/tests/principals.rs::a_guarded_mode_borrows_no_layer_that_is_not_its_own`. As first found: `define_lisp_mode`
  and `define_lisp_major_mode` refuse only a native mode's *name*
  (`core/src/mode.rs:767`, `core/src/major_mode.rs:730`); the layer is taken as given
  (`core/src/mode.rs:805`, `core/src/major_mode.rs:761`). `(define-minor-mode x-mode ""
  #:global #t #:keymap global-map)` makes `global` x-mode's layer: turning x-mode off
  (`core/src/mode.rs:467`) disables `global` everywhere, taking `C-g` and `M-x` with it.
  `#:keymap vterm-mode-map` turns the terminal's pass-through layer on in every buffer,
  and `#:keymap other-mode-map` (another package's or an init file's layer) makes that
  layer pass `minor_mode_layer_of` (`core/src/mode.rs:727`), so R90 lets the package bind
  in it.
- **Second pass: R91's remap check never matches (R96).** Resolved (security round 3, SEC-0133), reproduced: `package_may_bind` judges the key as `KeyTarget::parse` reads it. Tested: `core/tests/principals.rs::a_guarded_package_remaps_only_its_own_commands_however_the_remap_is_written`. As first found: `package_may_bind` strips
  `<remap>` and compares the rest with `ANSWER_COMMANDS` (`core/src/principal.rs:426`),
  but R6's form is `<remap> <exit-minibuffer>` (the brackets stay) and `[remap
  exit-minibuffer]` has no `<remap>` at all; both pass. The test's `"<remap>
  keyboard-quit"` is no valid key (`KeyTarget::parse`, `core/src/keymap.rs:45`), so it is
  refused for the wrong reason.
- **Second pass: a guarded package remaps others' commands (R97).** Resolved (security round 3, SEC-0133), reproduced: a remapping's `FROM` must be a command of the package's own. Tested: `core/tests/principals.rs::a_guarded_package_remaps_only_its_own_commands_however_the_remap_is_written`. As first found: Only the remapping's
  `TO` is checked (`core/src/principal.rs:420`); a global minor mode of a guarded
  package may remap `save-buffer`, `self-insert-command` or `find-file` to its own command
  everywhere.
- **Second pass: guarded layers take part in owner-only prompts (R98).** Resolved (security round 3, SEC-0133), reproduced: `Editor::lookup` leaves out every guarded package's mode layer (`layer_is_guarded`) while an owner-only or secret prompt is open in the minibuffer. Tested: `core/tests/principals.rs::a_guarded_packages_layer_takes_no_part_in_a_secret_prompt`. As first found: Lookup
  (`Keymaps::lookup_ranked`, `core/src/keymap.rs:890`) has no notion of the prompt's
  kind; a global minor mode of a guarded package that binds printable chords (or remaps
  `self-insert-command`) at 120 or 260 answers before R33's self-insert in a trust
  question or a secret prompt, one command per chord telling it which key was typed.
- **Second pass: a binding with no package is the owner's (R99).** `LispHost::may_bind`
  (`lisp-host/src/host.rs:308`) returns `Ok` when the runtime names no package, unlike
  spec/security/principals.md#R5's `(unknown)` for other requests; it rests on the
  runtime always naming one while package code runs, which no test checks.
- **Second pass: pending keys survive a change of window on one buffer (R100).**
  `set_current` clears them only when the buffer changes (`core/src/editor.rs:1884`).
- **Second pass: docstring lines are drawn uncleaned (R80).** which-key's entry is
  `first_line(&s.doc)` as stored (`core/src/which_key.rs:273`), with no removal of control
  or bidirectional characters and no length bound; neither the core nor the engine's
  panel (`engine/src/which_key.rs`) cleans it. Labels are cleaned (`R80` resolved above);
  docstrings are not (spec/input/commands.md#R93).
- **Open: `define_layer`'s layers (R90).** A layer a package creates with `define_layer`
  is not counted as its own (only its modes' layers are); the Lisp has no way to call it
  today, so nothing is refused that R90 allows.

### Found in the third hardening pass (2026-11-22)

- **Keys from another window reach the prompt (R101).** Resolved (fourth round): a key-down from a window whose frame is not the editor's focused frame is dropped (`key_is_for_another_frame`), the focused frame's window is brought forward and `A prompt is open in another frame` is said; a key-up still ends a held key. As found: `on_window_event` hands every
  key event to `on_key_event` without its frame (`shell/src/app.rs:1839-1843`,
  `:1050`), and the keys go to the editor's focused frame. On `Focused(true)` for another
  frame the shell calls `focus_frame` and drops its error (`let _ =`,
  `shell/src/app.rs:1854-1858`); `focus_frame` refuses while a prompt is open
  (`core/src/frame.rs:267-271`). So with a trust question open in frame A, clicking frame
  B's window and typing sends the keys to A's minibuffer: a `y` typed in B answers a
  question the owner cannot see. Found by reading.
- **The typed-ahead delay counts from the opening only (R102).** Resolved (fourth round): the delay counts from `Minibuffer::seen_at`, which `Editor::question_became_visible` moves to now; the shell calls it when a window gets the keyboard (edom made active included) and when the focused frame's window stops being occluded. As found: `typed_ahead_of_question`
  (`core/src/editor.rs:3219-3225`) compares the monotonic clock with `opened()`
  (`core/src/minibuffer.rs:557-560`); the shell tells the editor nothing when edom becomes
  active again on the same frame (`shell/src/app.rs:1854-1858` acts only for another
  frame) or when a window stops being occluded. A question opened while edom was in the
  background has spent its 500 ms before the owner sees it. Found by reading.
- **A held key repeats through sleep and a lost key-up (R103).** Resolved in part (fourth round): `Occluded(true)` clears the held key, and once the system's own repeats of it have arrived, 3 s without one stops edom's repeat (`SYSTEM_SILENCE`), which covers a sleep, a lock or a switch away with the key down while the system's repeat is on. Left: no sleep or lock notification is observed, so with the system's key repeat off a lost key-up still repeats until the next key. As found: The held key is cleared on
  `Focused(false)`, quitting and panics (`shell/src/app.rs:1847-1851`, `:2057`, `:1372`,
  `:1403`, `:1423`, `:1833`); no sleep, screen-lock or session notification is observed
  anywhere in `shell/src` and `Occluded(true)` does not clear it, and `HeldKey::due`
  (`shell/src/held.rs:95-118`) repeats until `released` is called. Found by reading.
- **Reopened check (R80, R99, R100): still open, lines moved.** which-key's docstring line
  is still `first_line(&s.doc)` uncleaned (`core/src/which_key.rs:205-207`, `:273`);
  `LispHost::may_bind` still takes a request naming no package and no live invoke as the
  owner's (`lisp-host/src/host.rs:315-328`, `binding_principal` `:332-345`); `set_current`
  still clears the pending keys only on a change of buffer (`core/src/editor.rs:2079`).

### Fourth pass (2026-11-22)

- **Rechecked (R101, R102, R103):** the fixes are there. `key_is_for_another_frame`
  (`shell/src/app.rs:2229-2231`) drops a key-down from a window whose frame is not the
  focused one, checked before `on_key_event` (`shell/src/app.rs:1993-2005`); `focus_frame`
  refuses a change while a prompt is open (`core/src/frame.rs:267-270`), so the prompt's
  frame stays the focused one; `question_became_visible` runs on `Focused(true)` and on the
  focused frame's `Occluded(false)` (`shell/src/app.rs:2021-2025`, `:2134-2136`);
  `SYSTEM_SILENCE` is 3 s (`shell/src/held.rs:18`).
- **D-IME1. System text input (R104, R106 to R110).** Narrowed (2026-11-24, EV-0036): built
  as R106 to R110 say; what remains: (1) the press-and-hold accent menu and Dictation are
  not driven by any test (no test can hold a key or dictate into a hidden window), so
  whether AppKit's press-and-hold makes the held letter the marked text as R109 assumes,
  rather than replacing it through a range winit ignores, is unverified; if it does not,
  the accented letter follows the plain one; (2) marked text is in the echo area, not
  drawn at point; (3) AutoFill and Writing Tools, which replace a range of the text
  (`replacementRange`), get no text model from winit's view and are untested; (4) text
  sent to a terminal by R107 is not recorded into a keyboard macro, as keys are. As found:
  the shell never turned winit's IME on and had no `WindowEvent::Ime` arm, so such text
  went nowhere, and nothing said so.
- **D-IME2. What a dead key gives is unchecked (R105).** R40 of `spec/shell/app.md` drops
  the dead key's own event (`chord_from_key`, `shell/src/keys.rs`); whether the next key's
  winit text, with the system's input methods off, is the composed character, the second
  character alone, or both, depends on how AppKit fills `characters` without
  `interpretKeyEvents:`, and no test or run on such a layout has looked. Found by reading.
  Since R106 (2026-11-24) insert state has the input methods on: there a dead key starts a
  composition (marked text, R109) and the composed character is committed (R107), which is
  R105's first choice; normal state is as found.

### Eighth pass (2026-11-24)

- **D-IME3 (R111; medium, a secret shown and sent away). The system's input methods are
  on while a secret is typed.** Resolved (round 8, 2026-11-24): `system_text_taken` is
  false while a secret prompt, the terminal with the keyboard reading a password or a
  page's secret field has the keys (`system_secret_has_keys`), so `sync_ime` turns winit's
  IME off, a commit (Dictation, the Character Viewer) is refused with R108's word and a
  composition is neither kept nor shown. As found: `system_text_taken` (`core/src/system_text.rs:72-82`)
  holds in any prompt in insert state, the secret one included, and for a terminal with
  the keyboard whatever its program reads; `App::sync_ime` (`shell/src/app.rs:1069-1078`)
  turns winit's IME on from it alone, never looking at `secure_input_wanted`
  (`shell/src/app.rs:2444-2454`). So while `read-passwd` or `sudo` reads a password: a
  composition (a held letter's accent menu, a dead key on a layout with them, Kotoeri or
  Pinyin) is shown in clear as `Composing: TEXT` (`Editor::system_preedit`,
  `core/src/system_text.rs:142-156`, `set_message_unlogged`), and in a terminal, where no
  prompt is open, `accessible_view` exposes that message as the echo area's value and
  announces it (`core/src/accessibility.rs:101`, `webview/src/mac.rs` `ax_update`), so
  VoiceOver says the password aloud; Dictation and the Character Viewer type into the
  secret prompt or the password read (`Editor::system_text`, `:90-135`), Dictation
  having sent what was said to be recognised; an input method's learning dictionary
  keeps what was composed. Secure event input (spec/shell/app.md#R110, #R113) does not
  turn input methods off; `NSSecureTextField` does it through its text input context,
  which winit's view lacks. Found by reading.
- **D-IME4 (R112; medium, commands run that were never typed). One commit's chords are
  all typed, whatever the first ones did.** Resolved (round 8, 2026-11-24): the shell asks
  `system_text_may_go_on` before each chord after the first, which holds only while the
  buffer (and prompt) the text began in is current and still takes text; the rest is
  dropped, saying how many characters. In a prompt a line break is not typed: the text up
  to it is, and the echo area says how many characters were not (`system_text_done`). As
  found: `Editor::system_text` checks
  `system_text_taken` once (`core/src/system_text.rs:96`) and returns every chord;
  `App::system_text` (`shell/src/app.rs:1136-1147`) sends them through `on_chord` one
  after another with nothing checked between. A line feed becomes `RET`
  (`core/src/system_text.rs:127`): in a prompt it accepts it, and the chords after it go
  to whatever has the keyboard then, the buffer in normal state among them, as commands.
  Dictation's "new line" makes such a line feed. Found by reading.
- **D-IME5 (R113, R108; medium for an Emacs-keys setup). With evil off every buffer is
  typed into.** Resolved (round 8, 2026-11-24): a buffer takes system text only where
  every letter `a` to `z` would insert itself (`chord_self_inserts`: bound to
  `self-insert-command` or a remap of it, or unbound where text is typed), and a commit
  whose letters or digits do not all insert is refused. As found: `inserts_text` is `!self.evil.enabled || state == Insert`
  (`core/src/evil/mod.rs:757-759`), so with evil off `system_text_taken` holds in dired,
  magit's status, `*Help*` and every other buffer whose letters are commands: text the
  system types there is sent as those letters through the key path, running the
  commands (dired's `x`, magit's `k`, `s`, `c`), against R108's "never read as
  commands". With evil on the same holds for a buffer in insert state whose mode binds
  letters in insert state. Found by reading.
- **D-IME6 (R109; low). A replacement outlives its composition, and a terminal's is
  taken on the key alone.** `system_preedit("")` ends the composition
  (`core/src/system_text.rs:143-146`) but leaves `system_text.replaces` set; the next
  commit, a Character Viewer insert (R110) among them, takes it while point and the letter
  are unchanged and deletes the letter first (`:91`, `:101-105`, `:123-125`). In a terminal,
  `system_replace_here` (`:172-179`) takes any composition that starts as the held
  letter as its accent menu without knowing the letter was typed, and `last_down`
  (`shell/src/app.rs:1153`, `:1386-1395`) can be stale, since winit sends no key event
  for a key an input method takes and no key-up while it composes: the commit then sends
  byte 127 before the text and deletes a character the program had. Found by reading.

### Ninth pass (2026-11-24)

D-IME3, D-IME4 and D-IME5 marked resolved in round 8 were checked against the code and
hold in the editor: `system_text_taken` returns false first when `system_secret_has_keys`
(`core/src/system_text.rs:88-90`, :103-111), `system_preedit` ends a composition over a
secret (:235), `system_text_may_go_on` stops a commit once it left its buffer or prompt
(:203-218), and a prompt's commit is cut at its first line feed (:143-157); the shell asks
`system_text_may_go_on` before each chord after the first and `system_text_done` at the
end (`shell/src/app.rs:1136-1150`), and `sync_ime` follows `system_text_taken` after every
engine turn (:1057, :1069-1077). What the round left, and what its tests do not reach:

- **D-IME7 (R114; low). Only letters and digits are checked.** `system_text` refuses a
  commit when one of its alphanumeric characters does not self-insert
  (`core/src/system_text.rs:131-140`); `system_text_taken` checks `a` to `z` (:100).
  Punctuation, symbols, `SPC`, `TAB` and `RET` are sent as chords whatever they are bound
  to in that buffer (:184-191), so a mode that binds `?` or `<` in a buffer where letters
  self-insert runs that command for a dictated question mark, and a commit's `RET` in a
  buffer runs what `RET` is bound to there. No built-in buffer is known to do this; a
  package's mode may. Found by reading.
- **D-IME8 (R111, R112; test does not cross the boundary).** The R112 test
  (`core/tests/system_text.rs::one_commit_is_typed_into_one_place`) types the chords with
  its own copy of the shell's loop (`commit_checked`), not `App::system_text`; that the
  shell asks before each chord, and that `sync_ime` turns winit's IME off when a secret
  prompt opens or a terminal starts reading a password, is checked by no test (R111's
  test checks only the editor's refusal). A secret read a terminal starts is seen by the
  100 ms watch (`terminal_watch_secret`, `core/src/terminal.rs:1164-1166`), so the input
  methods stay on, and a composition is shown, for up to that long after `sudo` asks;
  a commit in that time is refused by the editor's own check only if the terminal's
  session answers `reads_secret` there and then. Found by reading.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D-IME7** Resolved: `system_text` checks every character a commit types (a mark, a
  symbol, a space as `SPC`) against the buffer's binding and refuses the whole commit when one
  does not self-insert; outside a prompt a line break or a tab is typed only where `RET` or
  `TAB` inserts one (`chord_inserts_itself`) and is otherwise dropped, saying so.
- **D-IME8** Resolved in part: the app's loop is `shell/src/app.rs::type_system_text`, which
  its test drives with the editor's key path (R112, R114). Still to do: `sync_ime` turning
  winit's input methods off when a secret prompt opens or a terminal reads a password, and
  the 100 ms of the terminal's watch, need a window and are unchecked.
- The tests of R90 cross the host now
  (`lisp-host/src/boundary_tests.rs::a_guarded_package_binds_no_key_of_the_owners`); those of
  R91 and R95 to R98 still do not.
