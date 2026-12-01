# Decisions: which-key (the keys that can come next)

Same format as `../decisions.md`. The model is the project owner's Emacs configuration
(`keybinds.el`): the which-key built into Emacs 30 with `which-key-idle-delay` 0.3 and nothing
else set, and a general.el `SPC` leader whose groups are named with `:which-key`.

This is the core's half. Drawing the panel, the pause before it and its paging keys belong to
a front end; WK-0008 lists what is left for it.

## WK-0001 The core answers one query; the front end owns the pause

- **Date:** 2026-11-15
- **Context:** Invariant 5: nothing may be added to the typing path. The core has no clock and
  should not get one for this.
- **Decision:** `Editor::which_key() -> Option<WhichKey>` computes the list of next keys when it
  is called and at no other time. Nothing in the core calls it. It is `None` when no key
  sequence is in progress, and then it computes nothing.
- **What the typing path pays:** `Editor::handle_key` ends with `which_key_sync`, which tests
  whether a sequence is in progress (`pending` is non-empty, or an operator is pending) and
  whether one was before. When both are false, as for typed text and for single-key commands,
  it does nothing else. `Editor::which_key_computations()` counts the computations;
  `typing_computes_nothing_and_leaves_the_generation_alone` asserts it stays 0 through typing,
  motions, counts and edits, with evil on and off. The cost of the two tests has not been
  measured.
- **Alternatives:** computing the list on every prefix key and keeping it (work on the key path
  for a panel that usually is not shown); a timer in the core (a clock, and a thread or a
  polling call per frame).

## WK-0002 Entries are resolved by the code that resolves keys

- **Date:** 2026-11-15
- **Context:** A list that disagrees with what a key then does is worse than no list. Layers
  shadow each other by precedence, then by how near the focus the node is that brings the
  layer, then by age (`Keymaps::lookup_ranked`); prefixes of several layers merge.
- **Decision:** The choice of the winning layer moved out of `lookup_ranked` into
  `Keymaps::pick`, and both `lookup_ranked` and the new `Keymaps::next_keys` call it. For the
  keys typed so far, `next_keys` collects every key that any consulted layer has below them and
  asks `pick` about each longer sequence, with the same layer ranking `Editor::lookup` uses
  (`Editor::layer_rank`: enabled layers and the context layers of the focus). An entry is
  therefore a command with the layer it comes from, or a prefix, exactly when dispatch would
  run that command or wait.
- **Each entry** (`WhichKeyEntry`) has the key and its text, the layer whose binding takes
  effect, and a target: `Command { name, doc, effect }` with the first line of the docstring
  (`doc` is empty and `effect` is `None` for a key bound to a command nobody defined), or
  `Prefix { label, named, bindings }`, where `bindings` is the number of commands reachable
  through it, counted with the same resolution, so a binding shadowed from above is not counted
  and one merged in from below is.
- **`WhichKey`** also has the keys typed so far (`prefix`, and `prefix_text` such as `3 SPC b`
  or `d 2 i`; this is `Editor::keys_in_progress`, so a count and an operator are in it), the
  label of the prefix itself, the pending operator, and whether `describe-key` is reading.
- **ESC with evil on.** `ESC` abandons an unfinished sequence before lookup
  (`evil_before_key`), so a binding of `<prefix> ESC` cannot be reached. Such keys are left out
  of the entries and of the counts. With evil off they are listed.
- **Test:** `every_listed_key_does_what_its_entry_says` takes 30 prefixes (the leader and its
  groups, `g`, `C-h`, `C-x`, `d i`, `c a`, the operators alone, with counts, in visual state,
  with evil off, and in an editor with layers above and below the leader, a buffer-local
  binding and a Lisp command).
  For every entry it builds the editor again, types the prefix and presses the key: a command
  entry must run that command, `describe-key` must name the same command and layer, and a
  prefix entry must leave the editor waiting with as many reachable commands as it said. For
  every key bound anywhere that is not listed, pressing it must be undefined (not checked for
  the operators alone, whose list is not complete by design, WK-0003).
- **Alternatives:** walking the layers in precedence order and merging their maps by hand
  (a second implementation of shadowing to keep in step with the first).

## WK-0003 What counts as a key sequence in progress

- **Date:** 2026-11-15
- **Decision:**

  | State                                         | Listed | Entries                                     |
  |-----------------------------------------------|--------|---------------------------------------------|
  | After a prefix key (`SPC`, `C-x`, `C-h`, `g`) | yes    | what the active layers bind below it        |
  | Inside an operator after a prefix (`d i`)     | yes    | the same; the prefix text is `d i`          |
  | An operator waiting for its motion (`d`, `c`, `y`) | yes | the keys of `evil-operator-pending` and `evil-motion` |
  | A count, then a prefix or operator (`3 SPC`, `d 2`) | yes | as above; the count is in the prefix text |
  | A count alone (`3`), `C-u` alone              | no     |                                             |
  | A key waiting for a character (`f`, `t`, `r`) | no     |                                             |
  | `describe-key` reading, after a prefix        | yes    | the same list, `describing` set             |
  | `describe-key` reading, after an operator key | no     |                                             |

- **`g` and `z`** are ordinary prefixes in the layers (`g g`), so they need nothing special. No
  key is bound under `z` yet. There are no register prefixes (`"a`): evil here has the unnamed
  register only.
- **Operator pending.** After `d` every key is live, as in normal state: `C-f` runs
  `forward-char` and the operator is dropped. Listing all of them would list `global`. The
  entries are the keys whose winning binding is in `evil-operator-pending` or `evil-motion`,
  which are the ones that give the operator something to act on (the motions, the text-object
  prefixes `i` and `a`, the operator key again for `dd`, the digits of a count, `ESC`). They
  are still resolved by `pick`: a key of those layers that a higher layer shadows is not
  listed. So this list is exact for what it shows and deliberately not complete.
  which-key's own default (`which-key-show-operator-state-maps` nil) does not show it; the
  task asked for it, so `WhichKeySettings::show_operator_state` defaults to on and can be
  turned off, after which `d` alone is not a sequence and `d i` still is.
- **A count alone is excluded** because it narrows nothing: every key of the state may follow,
  and the panel would be the whole normal-state map. The same holds for `C-u`. which-key does
  not show for them either.
- **A pending character read is excluded** because what follows is any character, not a key
  with a binding.
- **`describe-key` after an operator key** (`SPC h k d`): the keys that follow are resolved by
  `evil_resolve_after_operator` against layers that are not on, with its own treatment of
  counts. Listing them would need that resolution a second time; it was left out.
- **Alternatives:** treating the operator state as a prefix of every active layer (truthful,
  and mostly keys that have nothing to do with the operator).

## WK-0004 Order: which-key's default

- **Date:** 2026-11-15
- **Decision:** Entries are sorted as which-key's default `which-key-key-order` sorts them,
  which the owner's configuration leaves in place: the short named keys first (`DEL`, `ESC`,
  `RET`, `SPC`, `TAB`), then single characters in code point order (digits and most
  punctuation, capitals, small letters), then function keys by number, then chords with
  modifiers (by their modifiers, then by the key under them in this same order), then the
  other named keys (`<left>`). Commands and prefixes are not separated. Two entries never
  compare equal, so the order is the same on every call.
- **From memory.** The order was written from recollection of which-key's
  `which-key--key-description<`, not checked against its source in this session.
- **Alternatives:** prefixes first (`which-key-prefix-then-key-order`), or by description; both
  are settings of which-key the owner does not use.

## WK-0005 Prefix labels belong to a layer

- **Date:** 2026-11-15
- **Decision:** A layer holds names for key sequences beside its bindings:
  `Editor::set_prefix_label(layer, &KeySeq, Option<&str>)`, `set_prefix_label_str(layer,
  "SPC b", "Buffer")`, `prefix_label(layer, &KeySeq)`. A name may be given before anything is
  bound below the prefix and goes when the layer is removed. A prefix that several consulted
  layers name has the name of the first of them in lookup order. An unnamed prefix is
  `+prefix` (`DEFAULT_PREFIX_LABEL`), which is what which-key shows; `named` tells the two
  apart.
- **The leader groups** are named when evil defines its layers (`which_key::label_leader`),
  with the strings of the owner's `:ignore t :which-key "…"` entries, unchanged, including
  their capitalisation: `e` Eval, `c` Configuration, `c n` Configure Nix, `c e` Configure
  Emacs, `c t` Toggles, `s` search, `p` Project, `w` Evil window, `f` File Management, `b`
  Buffer, `h` Help, `t` Terminal, `g` VCS, `m` Music, `TAB` Tabs, `n` Org, `r` Notes, `r q`
  Query, `r S` Server. Most have no bindings here yet; the name is there for the first one.
  `SPC q` has bindings but no name in keybinds.el, and `SPC o` is edom's own, so both show
  `+prefix`.
- **Commands are described by their docstring's first line,** not by the owner's per-key
  `:which-key` strings ("Kill buffer"). Those would be labels on bindings rather than on
  prefixes, which was not asked for.
- **Not reachable from Lisp:** there is no protocol message for labels (no protocol change in
  this step).

## WK-0006 Settings, and the state a front end reads

- **Date:** 2026-11-15
- **Decision:** `WhichKeySettings { enabled, idle_delay_ms, show_operator_state }`, read with
  `Editor::which_key_settings` and replaced with `Editor::set_which_key_settings`. Defaults:
  on; 300 ms, the owner's `which-key-idle-delay` (which-key's own default is 1 s); operator
  state on (WK-0003). The owner sets nothing else.
- **`Editor::which_key_status() -> WhichKeyStatus { generation, trigger }`** is what a front
  end reads after each key. It costs a few loads.
  - `generation: u64` changes whenever the sequence in progress changes: a key was added to
    it, it ended (a command ran, the key was undefined, `ESC`), `which-key-show` asked for the
    panel, evil was turned off, or the settings changed. It never decreases. It does not
    change for keys typed while no sequence is in progress, before or after. While it is
    unchanged, `which_key()` answers the same.
  - `trigger` is `Never` (no sequence; or which-key is off and nobody asked), `AfterMs(n)`
    (show if the generation is still this one after `n` ms), or `Now` (`which-key-show`).
- **The generation is brought up to date** at the end of `handle_key`, `run_command`,
  `run_command_with_args` and `set_evil`, and by `set_which_key_settings`. A sequence cannot
  change anywhere else.
- **`trigger` can say `AfterMs` when `which_key()` then answers `None`:** only in the
  `describe-key`-after-an-operator case of WK-0003, which the cheap test does not tell apart.
  A front end shows nothing for `None`.
- **Alternatives:** a timestamp of the last key (the core would read a clock); a callback into
  the front end (the core would know about front ends).

## WK-0007 Commands: `which-key-show` on `C-h` after a prefix, and `which-key-mode`

- **Date:** 2026-11-15
- **Context:** The owner binds neither. which-key shows its panel when `C-h` is typed after a
  prefix that does not bind `C-h` (`prefix-help-command`).
- **Decision:** `which-key-show` (effect `pure`) asks for the panel at once: the next
  `which_key_status().trigger` is `Now`, until the sequence changes. It works when which-key
  is off. With no sequence in progress it says so and changes nothing.
- **`C-h` is a fallback, not a binding.** When a sequence of two or more keys is bound to
  nothing and ends in `C-h`, key dispatch drops the `C-h`, runs `which-key-show` and leaves the
  sequence, its count and its pending operator as they were, so `2 SPC j C-h j` runs what
  `2 SPC j j` runs and `.` repeats `d i C-h w` as `d i w`. A prefix that binds `C-h` keeps its
  binding. `describe-key` and `key_bindings` report `<prefix> C-h` as `which-key-show` in the
  pseudo-layer `default`, as they report the self-insert fallback, so the key still answers
  what it does and where that is defined.
- **`C-h` alone is the help prefix** (`C-h k`, `C-h f`, `C-h w`), so after it the panel lists
  those, and `C-h C-h` shows them at once. For the same reason `d C-h` is the help prefix
  inside an operator and not a request for the operator's panel.
- **`which-key-mode`** (effect `local`, unbound, as in Emacs) toggles
  `WhichKeySettings::enabled` and reports the new state in the echo area.
- **Alternatives:** binding `C-h` under every prefix of every layer (bindings that must follow
  every `bind-key`); a `which-key-C-h-dispatch` menu with paging keys (WK-0008).

## WK-0008 Left for the front end

- **Date:** 2026-11-15
- **Decision:** The core does not draw, time or page.
  - **Timer.** After each key (and after running a command for the user), read
    `which_key_status()`. If `generation` differs from the one last seen: hide the panel,
    cancel the timer, and by `trigger` do nothing, start a timer of that many milliseconds, or
    show at once. When the timer fires and the generation is still the same, call
    `which_key()` once and show the result if it is `Some`.
  - **Panel.** `prefix_text` and `label` for a heading; for each entry `key_text`,
    `description()`, `is_prefix()`, and the target's fields for whatever more is shown (effect
    class, `bindings`, `layer`). `operator` and `describing` are there for the heading.
  - **Paging.** `entries` is the whole list in order and its length is the total;
    `WhichKey::page(start, len)` is a window of it. Keys to turn the page are not defined:
    while a sequence is in progress every key belongs to the sequence, so they have to be
    taken before `handle_key`, or the fallback of WK-0007 has to grow from `C-h` into
    which-key's `C-h` followed by `n` and `p`. Neither is done.
  - **Whether a visible panel follows the next prefix key at once.** After `which-key-show`,
    the next prefix key gives `AfterMs` again, which is which-key's behaviour with
    `which-key-idle-secondary-delay` unset. A front end may instead keep a visible panel and
    refill it immediately.

## WK-0009 The front end's half: the pause, the panel, the pages

- **Date:** 2026-11-15
- **Decision:** WK-0008 is built in the engine (`engine/src/which_key.rs`), so every front
  end has it.
- **The pause without a clock.** `WhichKeyTimer` follows `which_key_status()` after every
  key, click and pump. The engine reads no clock: a key carries the time it arrived
  (`Engine::key_at`), the timer turns `AfterMs(n)` into an instant, and
  `Engine::next_deadline()` hands that instant to the host, which calls `Engine::tick(now)`
  when it has come (`docs/engine.md`, "Deadlines"). The shell folds the deadline into its
  event loop's `WaitUntil`. Tests give the time and never sleep
  (`the_which_key_panel_comes_after_the_pause_and_goes_with_the_sequence` in
  `engine/tests/windows.rs`, and the timer's own in `which_key.rs`).
- **`which_key()` is called once per panel,** when the pause is over or the panel was asked
  for, and again only when the sequence changes while the panel is up.
- **A panel that is up follows the next prefix key at once.** which-key with
  `which-key-idle-secondary-delay` unset hides it and waits again. Here that would move
  the windows above it twice within a third of a second, so the panel is refilled in place.
- **The panel** is the element `whichkey` between the window area and the minibuffer:
  a heading (the keys typed so far, the prefix's name, and the page when there are several)
  and the entries in columns, each column a pair of flex columns for keys and descriptions.
  A prefix is marked with `+` before its group's name and drawn in the cursor's colour, as
  the keys are. A description is the first line of the command's docstring (WK-0005), cut
  at 27 characters, which-key's `which-key-max-description-length`.
- **Rows, columns and pages are decided in code,** from how much fits, as for a prompt's
  candidates: as few rows as show every entry in the frame's width, up to a third of the
  frame's text rows less the heading and never more than ten; if that is not enough, pages
  of that many rows (`plan` in `which_key.rs`). Widths are counted in characters. A frame
  with fewer than six text rows shows no panel.
- **Turning pages: the keys are taken in the front end.** After `C-h` asked for the panel
  (the trigger is `Now`), `n` and `p` turn its pages, going round, when it has more than
  one page; the heading says `1/3  C-h n, C-h p`. They are taken in `Engine::key_at` before
  the editor sees them, and the sequence in progress stays as it is. Every other key, and
  `n` and `p` when everything fits or when the panel came by itself after the pause, goes
  to the editor as always.
- **Why not in the core.** The other way WK-0008 names, growing the `C-h` fallback into
  `C-h n` and `C-h p`, needs a state in key dispatch between "`C-h` was typed" and the next
  key, a page number in the core that only a front end can bound (the page count depends on
  the frame's width), and the same in `describe-key`. The interception is twenty lines.
- **What it costs: invariant 2.** `n` and `p` in that state do not resolve through the
  keymap, so `describe-key` cannot say what they do there. This is the one key the engine
  takes for itself. Moving it into the core as commands (`which-key-next-page`) is the
  clean end state, and what to do if a second such key appears.
- **Cost,** by `showing_the_panel_does_not_disturb_the_windows`
  (`engine/src/view/tests/which_key.rs`): two windows on a buffer of 100,000 lines.

  | Frame                          | Restyled                         | Buffer lines shaped | Other work                      |
  |--------------------------------|----------------------------------|---------------------|---------------------------------|
  | Panel hidden, nothing changed  | 0                                | 0                   | none; `which_key()` not called  |
  | The prefix key                 | 0                                | 0                   | one box: the keys in the echo line |
  | Panel shown                    | the panel's elements, once each  | 0                   | one layout pass; no window box built |
  | The frame after                | 0                                | 0                   | none                            |
  | Panel hidden again             | at most the panel's elements     | 0                   | one text: the echo line         |

  While hidden the panel costs one comparison a frame.
- **Not done:** `which-key-show` from `M-x` cannot show anything (no sequence is in
  progress then, as in the core); the panel is not scrollable by mouse; descriptions cut
  at 27 characters often share their beginning ("Make the selected window a…"), which
  names set per key, as the owner's `:which-key` strings are, would cure (WK-0005).
