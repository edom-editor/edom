# Settings, hooks, modes and advice

## 1. Scope

This part is the extension surface that is neither a key nor a command: the settings
registry (types, defaults, global and buffer values, names, where a value came from, who
may set what, what `reload-init` does with them); events and services (the core's hooks,
when they run, with which buffer current, in what order, what an error in a handler does,
local hooks); minor and major modes (definition natively and from Lisp, the mode command and
its argument, bodies, hooks, lighters, keymaps, `auto-mode-alist`); and advice (every
combinator, depth, which runs run advised, `advice-state`).

It does not cover keymap precedence (spec/keymaps.md R17, R18 give the mode layers'
precedences), commands and their effect classes (spec/commands.md), or what any particular
setting or hook does beyond its contract here; the core settings are listed by `M-x
list-settings` and described by `describe-variable`.

## 2. Terms

- **Setting**: a name in the registry with a spec: kind (type), default, docstring, scope
  (`Global`, or `Buffer`: global with a value of its own in each buffer that sets one), and
  for a package's setting the programs it names. A **core** setting has a plain name; a
  native **package** setting is held by its package as `(package, key)` and named
  `PACKAGE-KEY`; a **Lisp-defined** setting (`define-setting`, an Elisp `defcustom`) lives
  with the core's settings and has a definer.
- **Value**: the protocol's values: booleans, integers, strings, lists; `()` is nil, which
  for a setting means "unset: the default" (but a native package's list setting keeps `()`
  as the empty list: spec/packages/api.md#R26).
- **Origin**: where a value was set from: `Init(file:line?)`, `Lisp(file:line?)`, `Command`,
  `Session`, `Program`, `Package(name)`.
- **Owner's origin**: every origin but `Package(_)`.
- **Event** (hook): something that happened, with an Emacs name, a docstring, argument names
  and whether Lisp may subscribe. **Service**: a question the core asks packages.
- **Handler**: a native package's function subscribed to an event, or a Lisp function (by the
  runtime's handler id) subscribed with `add-hook`; a **local** handler belongs to one
  buffer.
- **Minor mode**: a `Mode`; **major mode**: a `MajorMode` with an optional parent; the
  **chain** of a major mode is the mode followed by its ancestors, nearest first.
- **Advice**: a Lisp function wrapped around a command or a runtime function, with a
  combinator (`how`), a depth from -100 (outermost) to 100 (innermost), a handler id, and the
  file (package) that added it.

## 3. Interface

### Commands

| Command | Effect | Notes |
|---|---|---|
| `package-set` | external | `PACKAGE KEY VALUE [FILE:LINE]`; package `""` is the core; what `setopt` runs (R7) |
| `describe-variable` (`C-h v`), `describe-symbol` (`C-h o`), `list-settings` | local | show settings and hooks (R9, R27) |
| `customize-set-variable`, `set-variable` | local | `[NAME [VALUE]]`; set a setting for the session (R92) |
| `customize` (= `list-settings`), `customize-variable`, `customize-option` | local | `[NAME]`; *Settings* at a setting's line (R92) |
| each mode `NAME`, and `global-NAME` of a globalized mode | the mode's (local; reversible with a Lisp body) | R31 |
| each major mode `NAME` | local; reversible with a Lisp body | R41 |
| `run-mode-body` | (the runtime's) | R35, R44 |
| the `set-*` aliases (`set-key-repeat`, `set-candidate-rows`, `set-fill-column`, ...) | local | set the setting they name |

### Settings this part owns

| Setting | Type | Default |
|---|---|---|
| `auto-mode-alist` | list of `(REGEXP MODE)` pairs | `()` |
| `mode-line-collapse-minor-modes` | `#t`, `#f`, or a list of mode names | `#f` |
| `mode-line-percent-position` | `#t` or `#f`: the mode line's `All`, `Top`, `Bot`, `N%` after the position | `#t` |
| each minor mode `NAME` (and `global-NAME`) | boolean; buffer-local for a buffer's mode | off (on for `#:init-value`) |

### Events (`core/src/package/hooks.rs` `EVENTS`, plus Lisp-only ones)

| Event | Arguments | Lisp | When |
|---|---|---|---|
| `pre-command-hook` | none | yes | before each outermost command (R25a) |
| `post-command-hook` | none | yes | after each outermost command (spec/commands.md R40, R41) |
| `after-lisp-batch-hook` | none | no | after a Lisp batch outside a command |
| `background-poll-hook`, `background-waker-hook` | none / waker | no | between frames; when the front end gives a waker |
| `kill-buffer-hook` | buffer | yes | a buffer is about to be killed |
| `after-set-visited-file-name-hook` | buffer | yes | a buffer visits a file from now on |
| `auto-mode-hook` | buffer, path | yes | a buffer visits a file at a path from now on |
| `find-file-hook` | buffer | yes | a file was opened for the owner and made current |
| `after-rename-file-hook` | buffer | yes | the visited file was moved under it |
| `file-changed-on-disk-functions` | buffer, text | no | the file of a buffer a package keeps in step changed on disk, or is gone (spec/core/files.md R98) |
| `after-write-file-hook` | buffer | yes | edom itself wrote the buffer's file |
| `after-save-hook` | buffer | yes | the buffer's file was saved, by edom or a package |
| `trust-changed-hook` | none | yes | a directory became trusted, or stopped being trusted (`untrust-directory`) |
| `trust-declined-functions` | path | yes | the owner declined to trust a directory |
| `terminal-command-end-hook` | buffer | yes | a command run in a terminal ended |
| `embark-after-export-hook` | buffer | yes | a list of places was exported or listed again |
| `files-changed-hook` | none | yes | a command moved, copied, made or deleted files |
| `window-configuration-change-hook`, `window-selection-change-functions` | none | yes | after a command changed the windows / the selected window |
| `focus-in-hook` | none | yes | a frame got the focus |
| `after-mode-change-hook` | mode, buffer, on | yes | a minor mode was turned on or off |
| `after-change-major-mode-hook` | buffer | yes | a buffer was turned to a major mode, after the mode hooks |
| `after-init-hook` | none | yes | the init files have loaded (or at once without any) |
| `after-load-functions` | file | yes | a package `use-package` declared has loaded, with its name (decision 0191) |
| `after-change-functions` | (the transaction) | yes | a transaction was logged; sent by the host |
| `timer-event-handler` | (timer) | yes | a Lisp timer is due |
| `compilation-handle-exit` | code, timed-out, cancelled, failed, not-found | yes | a run `compilation-start` started ended: its own function only (control-library R133) |
| `NAME-hook` of each minor mode | buffer, on | yes | R33 |
| `NAME-on-hook`, `NAME-off-hook` of each minor mode | buffer | yes | R33 |
| `NAME-hook` of each major mode | buffer | yes | R43 |

### Rust (`edom_core::Editor`; packages through `edom_api`)

Settings: `setting_value(name)`, `setting_in(name, buffer)`, `setting_is_local`,
`setting_spec`, `setting_origin(package, name)`, `setting_definer`, `settings()`,
`set_setting(name, value)`, `set_setting_from(name, value, origin)`,
`set_setting_local(name, buffer, value)`, `set_setting_default(name, value)`,
`package_set(name, key, value)`, `package_set_at(..., at)`, `package_setting(name, key)`,
`package_setting_spec`, `split_setting_name(name)`, `while_loading_init(f)`,
`init_settings_loaded()`, `define_lisp_setting(LispSettingDef)`, `take_setting_changes()`.
`SettingKind::{Bool, Int, Number, Str, Path, Choice, Size, ListOf, Or, Cons, Any, Program}`,
`SettingSpec::check`, `SettingScope`, `SettingOrigin`.

Hooks: `add_hook::<E>(handler)`, `provide::<S>(provider)`, `register_hook`,
`registered_hooks`, `run_registered`, `events()`, `event(name)`, `lisp_add_hook(LispHook)`,
`lisp_remove_hook(handler)`, `lisp_hook_handlers_in(event, buffer)`, `hook_functions(name)`,
`take_lisp_hooks()`.

Modes: `Mode::new(name, doc, source)`, `.global()`, `.buffer_state(get, set)`,
`.global_state(get, set)`, `.globalized(...)`, `.lighter(l)`, `.layer(l)`, `.effect(e)`,
`.keys(...)`, `.message(f)`; `define_mode`, `mode_on(name, buffer)`, `set_mode(name,
buffer, on)`, `modes()`, `modes_on(buffer)`, `mode_line_lighters(buffer)`,
`define_lisp_mode(...)`. `MajorMode::new(...)`, `.parent(p)`, `define_major_mode`,
`set_major_mode(buffer, name)`, `major_mode(buffer)`, `derived_mode_p(buffer, mode)`.

Advice: `lisp_advise(LispAdvice)`, `lisp_unadvise(handler)`, `command_advice(name)`,
`advice_of(name)`, `inactive_advice()`, `take_advice_state()`, `run_command_unadvised`.
`AdviceHow` (ten combinators).

### Protocol

`define-setting`, `setting` (query and notification), `setting-type`, `subscribe`,
`unsubscribe`, `hook`, `define-mode`, `define-derived-mode`, `advise`, `unadvise`,
`advice-state`, `major-mode` (`docs/reference/protocol.md` sections 6 and 7).

### Lisp (`lisp/control`, `lisp/runtime/api.rkt`)

`setopt`, `setq-local`, `define-setting`, `symbol-value`, `add-hook`, `remove-hook`,
`hook-functions`, `define-minor-mode`, `define-derived-mode`, `derived-mode-p`,
`major-mode`, `advice-add`, `advice-remove`, `advice-mapc`, `advice-member-p`, and every
mode name as a function and a variable (`docs/reference/lisp-api.md` sections Setting,
Hook, Advice, Mode).

## 4. Behaviour

Rules are numbered in groups of ten by topic; a number skipped between groups was never
used.

### Settings

- **R1.** A value MUST be checked against the setting's kind before it is stored, and nil
  MUST always be accepted (it unsets). The kinds take: `Bool` a boolean, the strings `on t
  true yes` / `off nil false no`, or the integers 0 and 1; `Int` an integer or a string that
  parses as one; `Number` an integer, or a string that parses as an integer or as a finite
  float (kept as the trimmed string); `Str`, `Path` a string; `Program` a non-blank string
  (trimmed); `Choice` one of its strings (trimmed), or `#t`/`#f` naming `t`/`nil` where those
  are choices; `Size` an integer of at least 1, or a string of one, or `"N%"` with N from 1
  to 100; `ListOf(K)` a list all of whose items K takes; `Or(Ks)` what the first K that takes
  it makes of it; `Cons(A, B)` a list whose first item A takes and whose rest B takes (or, when
  B does not take a list, exactly one more item B takes); `Any` anything. A refused value
  MUST fail with `bad-input`, `NAME takes WHAT, not VALUE`.
- **R2.** A setting's global value MUST be what was set, else its default. A buffer's value
  of a `Buffer`-scoped setting MUST be its own, else the global value. `set_setting_local` on
  a `Global` setting MUST fail with `bad-input` (`NAME has one value for all buffers: set it
  with setopt`); nil removes the buffer's own value. A buffer that is killed takes its own
  values with it.
- **R3.** When a value changes, the setting's apply function MUST run; if it fails, the old
  value MUST be put back and the error returned.
- **R4.** Every value set MUST record its origin, worked out from what runs now, first match
  winning: an init file loading → `Init(at)`; the session being restored → `Session`; a
  principal other than the owner running (a guarded package, remote control) →
  `Package(name)`; a command a Lisp command asked for → `Lisp(at)`; inside a command →
  `Command`; else `Program`. Setting nil MUST drop the origin.
- **R5.** A setting whose kind is or contains `Program` MUST be set only from an owner's
  origin; otherwise it MUST fail with `not-granted` (`NAME names a program edom runs, which
  only the owner sets (...): not ORIGIN`). Remote control's own settings likewise.
- **R6.** `set_setting_default` MUST change the default (checked), and apply it at once when
  the setting has no value set.
- **R7.** `setopt NAME VALUE` (Lisp) and `package-set` MUST resolve NAME as: a core setting
  of that exact name; else a known package (native, Lisp, or declared by `use-package`) whose
  name and a dash prefix it with a non-empty key, preferring one whose manifest has the key,
  then the longest package name; else a core setting, failing with `bad-input` (`no setting
  NAME (M-x describe-variable lists them)`). A package's setting MUST be accepted before the
  package is registered or its setting defined, kept unchecked, and checked when the package
  is (a value that does not fit then gets the default and a message `ERROR: it has its
  default`).
- **R8.** A Lisp-defined setting MUST be named `PACKAGE-NAME` inside a `define-package`
  (an Elisp option keeps its library's name), and refused (`package-error`) when its name
  starts with another package's name and a dash, is a native package's setting, or was
  defined by another file; outside a package, a name that is a core setting MUST be refused
  (`bad-input`). A name with whitespace, a type that is none, or a default the type refuses
  MUST fail with `bad-input`. Defining it MUST reply with its value now.
- **R9.** `describe-variable` MUST show a setting's type, value, default, buffer value, where
  it was set and defined, and its docstring; `list-settings` lists every setting, edom's
  first, then by package, editable for the session.
- **R92.** `customize-set-variable` (and `set-variable`, the same command) with no
  argument MUST read a setting's name with completion over every setting `list-settings`
  lists, annotated with its value and its docstring's first line, accepting only one of
  them, then read the value as `RET` in *Settings* does (a boolean's or a choice's values
  offered, else the value now as the input to edit) and set it for the session as a
  command (origin `Command`), checked against its type: a value the type refuses MUST
  leave the setting as it was. Given a name it MUST read only the value; given a name and a
  value it MUST set it at once, checked the same way. `customize-variable` (and
  `customize-option`) MUST show *Settings* with point at the start of the setting's line,
  reading the name the same way when not given one; a name that is no setting MUST be
  refused (`bad-input`). `customize` MUST do what `list-settings` does. Nothing MUST be
  written to a file.
- **R10.** `reload-init` MUST mark every setting with an `Init` origin; when the new init
  files have loaded, each marked setting they did not set again MUST go back to its default,
  and Lisp-defined settings the new runtime did not define again MUST be forgotten. A value
  set any other way MUST be kept.
- **R11.** The runtime MUST be told (`setting` notification) when the global value of a
  Lisp-defined setting changes; the control Lisp reads a setting by query each time it is used.
- **R12.** Disabling a Lisp package MUST take its settings out of the registry, keeping their
  values, and enabling it bring them back.

### Events and hooks

- **R20.** A native handler or provider MUST be registered only from a package's code
  (`package-error`, `a hook or a service is added only by a package's code`), run only while
  that package is enabled, run as that package, and go when it is disabled.
- **R21.** Running an event MUST call its native handlers first, in registration order, then
  queue it for the Lisp handlers that run now. Lisp handlers MUST be, for the event's
  buffer (its first argument when the event's first argument is `buffer`, else the current
  buffer), the buffer's local handlers first, then the global ones, each in the order added,
  leaving out those of a file whose package is disabled.
- **R22.** Lisp `add-hook` of an unknown event MUST fail with `unknown-event` (`no hook NAME
  (describe-variable lists them)`); of an event Lisp may not hear, `unknown-event` (`NAME is
  for native packages only`). Adding the same handler again MUST replace it. A local
  handler MUST name an existing buffer (`unknown-node` otherwise) and be forgotten when the
  buffer is removed, after its `kill-buffer-hook`. `DEPTH` MUST be `#f`. The events are the
  core's, the modes' hooks and the hooks packages define (decision 0186,
  spec/packages/model.md R80), each of which a guarded package hears as model R83 and R84
  say (`not-allowed` otherwise).
- **R23.** The functions of one run of a hook MUST run as one invoke of their own, held to
  `external`, with the event's buffer current, their edits one undo step after the command
  that caused the event; a command they run runs in that buffer (spec/commands.md R61).
- **R24.** A Lisp handler that fails MUST be said in *Messages* and the echo area as `Error
  in HOOK (FUNCTION): MESSAGE`, and the hook's other functions MUST still run.
- **R25.** `post-command-hook`'s Lisp handlers MUST run once per outermost command a key or
  `M-x` ran (for a Lisp command, when it has ended), and not for commands a hook's functions
  or a Lisp command run. What `after-change-functions` handlers change MUST NOT be reported
  to them again.
- **R25a.** `pre-command-hook` MUST run before each outermost command a key, `M-x` or a
  prompt's answer runs, native or Lisp, and not for commands a hook's functions or a Lisp
  command run, as `post-command-hook` (R25) runs after them. Its native handlers run
  before the command; its Lisp functions run as a hook's run does (R23), queued before
  the command and served with the host's next hook runs, so for a Lisp command they run
  as its invoke is sent, not before its first request.
- **R26.** A function added to a hook may be a command (a value, a quoted name, or `#'NAME`
  for a command not defined as a function of this Lisp): each run of the hook MUST run the
  command as `M-x` would with no arguments, and a mode (a name ending in `-mode`) MUST be
  turned on.
- **R27.** `describe-variable` of a hook MUST say its arguments and list what runs on it:
  `package P` for each enabled native subscriber, then each Lisp function with `[local to
  buffer B]` and `(FILE)` and `, its package disabled` as they apply.
- **R28.** `reload-init` MUST drop every Lisp handler and every queued call.

### Minor modes

- **R30.** Defining a mode MUST make: the command `NAME`; for a globalized mode the command
  and setting `global-NAME`; a boolean setting `NAME` (buffer-scoped unless global) whose
  value is whether the mode is on and setting which turns it on or off; the hooks
  `NAME-hook`, `NAME-on-hook`, `NAME-off-hook`; its layers if it has one (spec/keymaps.md
  R18) and the alias `NAME-map`; an entry of `describe-mode`. Defining a name that is a
  setting but not a mode MUST fail with `bad-input`. Defining a mode again replaces it.
- **R31.** The mode command MUST turn the mode on for a positive prefix argument and off for
  zero or a negative one; without one, by its argument: `"toggle"` toggles, a boolean or an
  integer (>0 on) or `yes`/`on`/`t` / `no`/`off`/`nil` or `()` (off); no argument toggles;
  anything else MUST fail with `bad-input` (`Give a number or #t or #f, not V`). It MUST then
  say the mode's message, or `Pretty mode enabled in current buffer` / `... disabled ...`
  (a buffer's mode), `Pretty mode enabled` (global), `Global Pretty mode enabled`
  (globalized), where Pretty is the name without `-mode`, each dash-separated word
  capitalized.
- **R32.** Turning a mode on or off MUST set its state (kept by the core, or by the feature
  that owns it), enable or disable its layers in the buffer (or everywhere for a global
  mode), run its Lisp body if it has one (R35), then run `NAME-hook` (native
  `after-mode-change-hook` handlers with the mode, buffer and state, then Lisp `NAME-hook`
  handlers with the buffer and state), then `NAME-on-hook` or `NAME-off-hook` with the
  buffer. Turning on a mode that is on MUST run the hooks again.
- **R33.** The mode line MUST show, after the major mode's name, the lighters (leading space
  removed) of the minor modes on in the buffer that have a non-empty lighter, in the order of
  the modes' names, except those `mode-line-collapse-minor-modes` names (`#t`: all), for
  which one `…` is shown.
- **R34.** A Lisp mode (`define-mode`) MUST have a name ending in `-mode` with no whitespace,
  MUST NOT be edom's or a native package's mode, and MUST NOT be the name of a command (other
  than a use-package stub, which gives way); its lighter MUST be cleaned as names shown for
  others are and cut to 24 characters, keeping a leading space. `#:init-value` MUST be refused
  for a buffer's mode and, for a global mode, turn it on once defined without running its
  body. Its command belongs to the file's package and is set aside while that is disabled;
  `reload-init` forgets it.
- **R35.** A Lisp mode with a body MUST, whenever it is turned on or off (by its command, its
  setting or a hook), run the body as part of that command, before its hooks, with the mode's
  buffer current, by handing the command on to the runtime's `run-mode-body` with the mode's
  name and the buffer; its command's class is then `reversible`.
- **R36.** In Lisp, every mode (whoever defined it) MUST be a function: `(M 1)` or positive on,
  `(M 0)` or negative off, `(M 'toggle)` toggles, `(M)` or `(M nil)` on; in a command or hook
  the mode's command runs; in an init file while it loads the mode's setting is set (so
  `reload-init` turns it off again when no longer set). `M` alone reads whether it is on in
  the current buffer.

### Major modes

- **R40.** Defining a major mode MUST be refused (`bad-input`) when its name does not end in
  `-mode` or has whitespace, its parent is not a major mode, it would derive from itself
  (`NAME cannot derive from P, which derives from NAME`), or, when it is new, its name is a
  command other than a use-package stub, which gives way (as R34's). It MUST make the command `NAME`, the hook `NAME-hook`, its layers (spec/keymaps.md
  R17) and the alias `NAME-map`. Defining a mode again replaces it; buffers in it keep it.
- **R41.** The command `NAME` MUST turn the current buffer to the mode.
- **R42.** A buffer MUST have at most one major mode. Turning it to a mode MUST disable the
  old chain's layers in it, enable the new chain's, take the nearest language of the chain
  (by the file's name where a mode says so), and set the mode line's name.
- **R43.** Then each parent's `NAME-hook` MUST run, the farthest first, then the mode's own,
  then `after-change-major-mode-hook`, each with the buffer. Turning a buffer to the mode it
  has MUST run them again.
- **R44.** A Lisp major mode with a body MUST run its body, after the bodies of the Lisp modes
  it derives from and before any hook, as part of the command that turned the buffer
  (`run-mode-body`), or, for a buffer given the mode outside a command, as a command of its
  own run by the front end. Its command is then `reversible`.
- **R45.** Visiting a file MUST give its buffer the mode of the first `auto-mode-alist` entry
  whose Emacs regexp matches the file's path and names a mode that exists and whose package
  is not disabled; else the built-in mode of the language edom's own mapping gives the name.
  `auto-mode-alist` MUST be a list of two-element lists of a regexp that compiles and a mode
  name (`bad-input`, `auto-mode-alist: "RE": WHY`, otherwise).
- **R46.** `derived-mode-p` MUST be the first of the modes given that the buffer's mode is or
  derives from. A buffer whose mode derives from `text-mode` is prose.
- **R47.** A package's modes MUST go when it is disabled, the Lisp's at `reload-init`; a
  buffer whose mode goes has none until it is given another.

### Advice

- **R50.** Advice on a command MUST be accepted whether or not the command exists, except on
  `keyboard-quit` and `reload-init` (`bad-input`, `NAME cannot be advised: it must work when
  the Lisp does not`). Adding a handler id again MUST replace it; in Lisp, adding the same
  function to the same name again does nothing, and adding advice whose `name` property is
  taken replaces that advice. The core keeps the `name` property (protocol 27, decision
  0185): advice of the same name from the same package on the same name replaces it, in
  every language; another package's of that name is another piece.
- **R51.** The advice of a command MUST be ordered outermost first: by depth ascending (-100
  outermost), and of one depth the newest first. Advice from a file whose package is disabled
  MUST NOT run.
- **R52.** Wherever a key, `M-x`, a prompt or `run-command` runs a command with Lisp advice
  as an outermost run, the core MUST hand it to the Lisp host with `advice` naming the
  handlers outermost first; a native command run inside another native command runs only
  its native advice (decision 0185). The runtime MUST combine them and run the command's own
  definition innermost (for a native command, `run-command` with `original`, which runs its
  native advice and it).
- **R53.** The combinators MUST be Emacs's: `around` calls `(F ORIG ARGS...)` in place of the
  original; `before`/`after` call `(F ARGS...)` before/after it and return the original's
  value; `override` calls `(F ARGS...)` instead; `before-while`/`before-until` call `F` and
  run the original only if it returned true/false; `after-while`/`after-until` run the
  original and then `F` only if it returned true/false; `filter-args` runs the original with
  the list `(F ARGS)` returns; `filter-return` returns `(F VALUE)`. A Lisp command's value is
  its body's; a native command's is `#t`.
- **R54.** The advised run MUST be held to the advised command's own effect class, whatever
  the advice does (an `override` that edits under a `local` command is refused,
  `effect-denied`); the command's and its advice's edits are one undo step.
- **R55.** `depth` MUST be an integer from -100 to 100 (the runtime refuses others); absent
  is 0.
- **R56.** The host MUST send `advice-state` with the inactive handler ids when that set
  changes, and once after the first advice; the runtime skips inactive advice on its own
  functions.
- **R57.** With no Lisp runtime alive, an advised native command MUST run as defined.
- **R58.** `describe-function` MUST list a command's advice (and a function cell's),
  outermost first, with who added it (the file, the native package or edom) and where it was
  added when that is known (decision 0185). `reload-init` MUST drop all Lisp advice; native
  advice stays.
- **R59.** A Lisp-defined setting's type MAY be `(cons A B)` (a list: A's first item, B's
  rest). `define-setting` (and an Elisp `defcustom`) MUST refuse a type that is or
  contains `program` with `bad-input` (`define-setting NAME: TYPE: a Lisp setting cannot
  name a program edom runs; ...`): only a native package's setting names a program edom
  runs (R5).
- **R60.** A major mode's layers MUST answer before the layers of the modes it derives
  from, whatever their order of definition (spec/keymaps.md R29, R73).
- **R61.** `auto-mode-alist`'s regexps (R45) MUST be matched against the file's whole path,
  as Emacs matches them against the file name with its directory.

### Bounds

- **R62.** A setting's value (from Lisp, a package, `setopt` or the session) MUST be at most
  1 MiB when printed as an s-expression and at most 32 levels of nested lists; a larger
  one MUST fail with `bad-input` (`NAME's value is too large`) and leave the old value.
- **R63.** A hook MUST hold at most 256 Lisp handlers (global and local together for one
  buffer); adding one more MUST fail with `bad-input` (`HOOK has 256 functions already`).
- **R64.** A hook run that is caused, directly or through the commands and mode changes its
  functions make, by a run of the same hook for the same buffer MUST be at most 8 deep;
  a deeper run MUST NOT happen and `Error in HOOK: it runs itself more than 8 deep` MUST be
  said once. This holds for native handlers (on the stack) and for Lisp ones (queued): a
  `foo-mode-hook` function that turns `foo-mode` on again (R32) runs the hook 8 times, not
  for ever.
- **R65.** A major mode's chain of parents MUST be at most 32 long; defining a mode whose
  chain would be longer MUST fail with `bad-input` (`NAME derives through more than 32
  modes`). A command MUST have at most 64 pieces of advice; one more MUST fail with
  `bad-input`.
- **R66.** At most 1000 minor modes and 1000 major modes MAY be defined from Lisp; one more
  MUST fail with `bad-input`.

### Errors and ordering

- **R67.** A minor mode whose body (R35) fails MUST end in the state it was asked for only
  if the body's error is caught by the mode's own code; otherwise its state MUST go back to
  what it was before the command, its layers with it, and its hooks MUST NOT run; the error
  is the command's (`Failed`). A major mode whose body fails MUST leave the buffer in the
  new mode (its layers on) and run no hook after the body, saying the error, as Emacs's
  `run-mode-hooks` does not run when the body signals.
- **R68.** A native handler that fails or panics MUST NOT stop the other handlers of the
  event, nor the Lisp handlers after them; its error is said as R24 says, with the
  package's name for FUNCTION.
- **R69.** A hook's functions MUST run in R21's order whatever the order the packages and
  files that added them were loaded in, except as `add-hook`'s order of calls says; a
  handler added while the hook runs MUST NOT run in that run, and one removed while it runs
  MUST NOT run after its removal.
- **R70.** Events raised while the Lisp runtime is not alive (restarting, dead) MUST NOT be
  queued for the new runtime: a hook run queued before a restart MUST never run (bad434ef),
  and the new runtime's handlers hear only events raised after its handshake.
- **R71.** A setting changed while a hook's functions run MUST be seen by the functions that
  run after the change (settings are read by query each use, R11); a value set by a hook
  function MUST have its origin as R4 says for the principal the function runs as.
- **R72.** A minor mode's command with a prefix argument MUST compare it as an `i64`:
  `i64::MAX` and every positive value turn it on, 0 and every negative value off; no prefix
  argument overflows (spec/commands.md R76).
- **R73.** Turning a buffer to a major mode MUST turn the old chain's layers off before the
  new chain's go on, and both before any of R43's hooks run, so no hook sees both chains'
  keys. What else a change of major mode resets (Emacs's `kill-all-local-variables`:
  buffer-local values, local hooks, minor modes) MUST be listed in this rule once
  decided; until then the code's behaviour is a divergence to settle. A mode change while
  a prompt is open in the buffer below MUST apply to that buffer, not to the minibuffer.
- **R74.** Adding the same advice twice MUST leave one (R50); removing advice that is not
  there MUST change nothing and succeed; removing it while the advised command runs MUST
  take effect from the next run.

### Principals

- **R75.** A guarded package MUST set only its own package's settings (`package-set`,
  `core/src/principal.rs`); setting a core setting or another package's MUST fail with
  `not-granted` whatever its kind (a guarded package cannot turn `clipboard-yanks-only`,
  `remote-control-methods`, `auto-mode-alist`, `key-repeat`, the leader keys or a trust or
  grant list).
- **R76.** A guarded package MUST advise only commands it defined, unless the owner gave it
  an `advise` grant naming the command (decision 0185, spec/packages/model.md R18); advice
  it adds to an owner's, another package's or a native command without one MUST be refused
  with `not-allowed` (`PACKAGE may advise only its own commands and functions: ...`), so it
  cannot override, filter the arguments of or skip a command the owner's keys run. What
  only the owner's code runs it never advises.
- **R77.** A hook function MUST run as the principal of the file that added it (SEC-0105),
  wherever the hook is run from; a guarded package's function on a global hook MUST be held
  to that package's grants, and the commands it runs to R86 of spec/commands.md.
- **R78.** No event MUST carry, and no hook function MUST be able to read, text of a
  concealed buffer (a secret being typed): `after-change-functions` and the change
  summaries MUST NOT be sent for the minibuffer while it is concealed, so neither the text
  nor the number and timing of the keys typed reach a handler (SEC-0093).
- **R79.** A guarded package's hook functions and timers MUST NOT hold the editor thread:
  they run in the Lisp runtime, under R49's advisory deadline of spec/commands.md and C-g
  (spec/commands.md R51), and a native handler MUST return within 1 ms (release build) or
  do its work on a thread.

### Hardening, second pass (2026-11-21)

- **R81.** A principal other than the owner MUST change only the hook functions and advice
  it added: `remove-hook` of a function another principal (the owner included) added,
  `advice-remove` of another's advice, and `advice-add` with a `(name . N)` that another's
  advice on the same function holds (which replaces it, R50) MUST change nothing and fail
  with `not-allowed` (`P may remove only its own hook functions and advice`). A function
  added by a command's name (R26) belongs to whoever added it, not to whoever names it.
- **R82.** `hook-functions`, `advice-mapc` and `advice-member-p` called for a principal
  other than the owner MUST list only the functions that principal added, so it cannot take
  the owner's closures (to remove them, R81, or to call them) from a hook's list. (The
  shared Elisp hook variables are the threat model's known limit, SEC-0105.)
- **R83.** `setq-local` run for a principal other than the owner is held to R75: it MUST
  set only a setting of that principal's own package, or a buffer mode that package
  defined, and only in the buffer it acts in (the invocation's buffer); a core setting
  (`fill-column`, `comment-syntax`, `auto-revert-mode`, `auto-fill-mode`, line numbers,
  wrapping, `jinx-mode`), another package's, or a third argument naming another buffer
  MUST fail with `not-granted`. Who may set what is stated once in
  spec/security/principals.md (R34, R35); this rule is its `setq-local` case.
- **R84.** A setting's value is readable by every principal (the `setting` query,
  `symbol-value`, `describe-variable`, `list-settings`); so no setting MUST hold a secret:
  a password, token or key is kept by the secret choke point (spec/security/broker.md), and
  a setting names it at most (the bookmark sync's user name, never its password).
- **R85.** Where a secret being typed must not go is spec/input/minibuffer.md#R89; this
  part's share is R78 (events and change summaries) and R83 (no setting set on the
  concealed buffer, spec/security/principals.md#R34).

### Hardening, third pass (2026-11-22)

- **R86.** `focus-in-hook` MUST run, and the immediate auto-revert look that goes with it
  (spec/core/windows.md#R50, FILES-0016), whenever a frame's window gets the keyboard:
  when edom becomes the active application again on the frame that was already focused,
  as well as when another frame is focused. With one frame, the common case, the hook and
  the look MUST still run on every return from another application, so that a file
  changed in another application is looked at before the owner's next key edits the stale
  text.
- **R87.** The principal checks of this part (R75 to R83) MUST NOT relax with the protocol
  version the runtime speaks (3 to 19, docs/reference/protocol.md). A request that names no
  `package` is read as the owner's (spec/input/keymaps.md#R99); that is sound only while
  the runtime names the package for every request package code makes, so the core MUST
  NOT load a guarded package (`load-package`, a `--package`, an `elisp-package`) into a
  runtime whose version lacks a `package` field on any request this part checks
  (`subscribe`, `advise`, `define-mode`, `define-setting`, `bind-key`), and MUST say so
  instead of loading it unguarded.

### Hardening, tenth pass (2026-11-24)

- **R88.** *What a command leaves behind keeps whose the command ran for.* A hook function
  added (`add-hook`, a local hook, `run-with-timer`'s handler, a setting's watcher) by code
  that runs while a command runs for a principal *P* other than its code's own (an owner's
  Lisp command a guarded package or remote control ran,
  spec/security/principals.md#R10) MUST run, whenever its hook later runs, for *P*, not for
  the file that added it: R77's "the principal of the file that added it" holds only when
  that file's code ran for itself. This is spec/security/principals.md#R38 for hooks.
- **R89.** The package a `subscribe` names MUST be taken as every other request's is
  (spec/security/principals.md#R5, `known_package`): a name the host did not have its
  runtime load is `(unknown)`, and the sandbox MUST NOT have a handler listed under an
  init file's name, so `describe-variable`, the disabling of a package and the timer check
  (R77, spec/security/principals.md#R29) see whose the function really is.
- **R90.** R63's 256 functions of a hook MUST NOT all be taken by principals other than the
  owner: a principal other than the owner MUST hold at most 64 functions of one hook (global
  and local together for one buffer), so that a guarded package cannot make the owner's
  init file's `add-hook` fail with "has 256 functions already".
- **R91.** R84 and R87 are withdrawn in part by the inversion (SEC-0166): a setting's value
  is read by a principal other than the owner only as spec/security/principals.md#R59
  says, and a request that names no package is `(unknown)`'s, never the owner's
  (spec/security/principals.md#R57). Where R84 or R87 say otherwise, R59 and R57 hold.

## 5. State and persistence

In memory: the registry (core and Lisp-defined specs, values, buffers' values, origins,
pending notifications, the marks of `reload-init`), package values (kept for packages not
yet loaded), hook registrations (native, Lisp, queued calls), mode definitions and the
states the core keeps, major mode definitions and each buffer's mode, the advice table.

Persisted: settings are not written by this part; `setopt` lines live in the owner's init
files, which edom never writes (`list-settings` copies a `setopt` form to the kill ring).
The session saves what features keep per buffer (buffers' own `fill-column`,
`auto-fill-mode`) and settings set by command (origin `Command`), which come back with
origin `Session` (the session part's specification); modes kept by the core whose state the
session saves come back with it (`core/tests/modes.rs::the_modes_saved_state_comes_back_with_the_session`).

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `bad-input` | `NAME takes WHAT, not VALUE` | R1 |
| `bad-input` | `no setting NAME (M-x describe-variable lists them)` | R7 |
| `bad-input` | `NAME has one value for all buffers: set it with setopt` | R2 |
| `bad-input` | `define-setting NAME: ...`, `define-setting: "NAME" is not a setting's name (no spaces)` | R8 |
| `package-error` | `define-setting NAME: a setting of the package P is P-NAME`, `... is the package P's ...`, `... defined already, by S` | R8 |
| `package-error` | `a hook or a service is added only by a package's code` | R20 |
| `not-granted` | `NAME names a program edom runs, which only the owner sets ...` | R5 |
| `unknown-event` | `no hook NAME (describe-variable lists them)`, `NAME is for native packages only` | R22 |
| `unknown-node` | (a local hook's buffer) | R22 |
| `bad-input` | `Give a number or #t or #f, not V`, `no mode NAME`, `NAME is a setting already, not a mode` | R30, R31 |
| `bad-input` | `a mode's name ends in -mode: "NAME"`, `NAME is edom's mode, or a native package's`, `NAME is a command already`, `NAME: only a global mode may be on from the start ...` | R34, R40 |
| `bad-input` | `NAME derives from P, which is not a major mode`, `NAME cannot derive from P, which derives from NAME` | R40 |
| `bad-input` | `auto-mode-alist: "RE": WHY` | R45 |
| `bad-input` | `NAME cannot be advised: it must work when the Lisp does not` | R50 |
| message | `Error in HOOK (FUNCTION): MESSAGE` | R24 |
| `bad-input` | `NAME's value is too large` | R62 |
| `bad-input` | `HOOK has 256 functions already` | R63 |
| message | `Error in HOOK: it runs itself more than 8 deep` | R64 |
| `bad-input` | `NAME derives through more than 32 modes`; (advice, mode counts) | R65, R66 |
| `not-granted` | `PACKAGE-SET: only the owner sets the settings of a package other than the code's own ...` | R75 |
| `not-allowed` | `PACKAGE may advise only its own commands and functions: NAME is OWNER's, and the owner has not allowed it (an advise grant)` | R76 |

After each error above the registry, the hooks, the modes and the advice MUST be as before
the call.

## 7. Security

A setting set by code the owner did not write records `Package(name)` as its origin, and
such code cannot set a setting that names a program edom runs (R5, decision 0101) nor remote
control's settings (SEC-0104). Hooks run held to `external` (R23) because they are the
owner's or a trusted package's code; the capability system still holds what they reach: a
program they start or a host they reach is the package's of the function that asks. Advice
cannot widen a command's class (R54). A Lisp mode's lighter is cleaned before the mode line
shows it (R34, SEC-0101). Values from Lisp are data checked against types, never evaluated
by the core.

By attacker (docs/threat-model.md):

- **A guarded package** sets only its own settings (R75), advises only its own commands
  (R76), runs its hook functions and timers as itself (R77), cannot learn a secret being
  typed from events (R78), cannot remove or list the owner's hook functions and advice
  (R81, R82), sets no buffer's own value of a setting not its package's (R83), and cannot
  hold the editor thread or loop a hook (R64, R79); its
  values, handlers, modes and advice are bounded (R62 to R66). Shared Elisp data (a hook
  list an owner's variable holds, changed with `setcar`) is the threat model's known
  limit: a lambda left there runs as its package (SEC-0105).
- **The remote-control client** sets no setting of remote control's (R5, SEC-0104) and,
  being a principal other than the owner, is held to R75 to R77.

## 8. Performance

Reading a setting is a map lookup; Lisp reads settings by query each use. Running an event
with no Lisp handlers queues nothing (`queue_lisp_hook` returns when no handler runs now); a
key that runs a native command with no advice and no Lisp hook sends nothing to the runtime
(decision 0121). `command_advice` returns at once when there is no advice. No bench measures
these alone.

- **R80.** Running an event with N native handlers and no Lisp handler MUST cost the editor
  thread O(N) and allocate nothing when N is 0; `setting_value` MUST be one map lookup
  (two for a buffer's value).

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `core/tests/settings.rs::values_are_checked_against_their_types_with_errors_naming_them`, `core/tests/settings.rs::the_kinds_check_and_name_themselves` |
| R2 | `core/tests/settings.rs::a_buffer_has_its_own_value_of_a_buffer_setting`, `core/tests/lisp_settings.rs::a_local_setting_has_a_value_per_buffer` |
| R4 | `core/tests/settings.rs::setopt_sets_core_settings_and_records_the_place`, `lisp/control/tests/control-test.rkt::"setopt sets the core's and the packages' settings, saying where"` |
| R5 | edom-helia's a_fetched_packages_code_cannot_name_a_program_and_the_owners_can |
| R6 | `core/tests/key_repeat.rs::the_setting_comes_from_a_command_and_a_default_does_not_override_it` |
| R7 | `core/tests/settings.rs::setopt_sets_a_package_setting_before_the_package_is_there`, `core/tests/settings.rs::the_set_commands_are_aliases_of_the_settings` |
| R8 | `core/tests/lisp_settings.rs::a_package_setting_is_typed_set_read_and_described`, `core/tests/lisp_settings.rs::an_elisp_option_is_a_setting_of_its_package`, `lisp/control/tests/control-test.rkt::"a package's settings are named PACKAGE-NAME (decision 0133)"`, `lisp/control/tests/control-test.rkt::"define-setting declares a typed setting and binds its name to its value"` |
| R9 | `core/tests/settings.rs::describe_variable_says_a_core_setting`, `core/tests/help.rs::list_settings_sets_for_the_session_and_copies_the_setopt_form` |
| R92 | `core/tests/help.rs::customize_set_variable_reads_a_name_then_a_value_from_anywhere`, `customize_variable_shows_settings_at_the_line_of_the_setting` |
| R10 | `core/tests/settings.rs::reload_init_resets_what_the_init_files_no_longer_set`, `core/tests/lisp_settings.rs::reload_init_forgets_the_settings_no_file_defines_again`, the distribution's setopt_in_the_init_file_sets_settings_that_reload_init_takes_back, `tests/integration/tests/owner_config.rs::reload_init_keeps_a_setting_the_owner_changed_by_command` |
| R11 | `tests/integration/tests/lisp_settings.rs::an_elisp_librarys_options_are_its_packages_settings_and_its_variables_follow`, `tests/integration/tests/lisp_settings.rs::a_lisp_package_setting_is_typed_read_at_once_described_and_kept_with_its_package` |
| R12 | `core/tests/lisp_settings.rs::disabling_the_package_takes_its_settings_away_and_enabling_brings_them_back` |
| R21 | `core/tests/hooks_modes.rs::a_hook_names_the_buffer_it_is_of`, `core/tests/emacs_pieces.rs::a_local_hook_runs_first_for_its_buffer_only_and_goes_with_it`, `tests/integration/tests/emacs_pieces.rs::a_local_hook_runs_for_its_buffer_only_and_goes_with_it` |
| R22 | `lisp/control/tests/control-test.rkt::"a local hook needs a buffer, and belongs to it"`, the distribution's emacs_names_of_keymaps_bind_and_refused_registrations_are_said |
| R23 | `tests/integration/tests/hooks_modes.rs::a_hooks_functions_have_its_buffer_current_edit_it_and_run_commands`, `core/tests/hooks_modes.rs::a_command_runs_in_a_buffer_keys_do_not_act_on_and_the_old_one_is_current_again` |
| R25 | `core/tests/hooks_modes.rs::lisp_post_command_hook_hears_the_owners_commands_not_what_lisp_runs`, `tests/integration/tests/hooks_modes.rs::post_command_hook_runs_once_a_command_and_not_for_what_its_functions_run` |
| R25a | `core/tests/hooks_modes.rs::pre_command_hook_runs_before_the_owners_commands_not_what_lisp_runs` |
| R20, R27, R28 | `tests/integration/tests/lisp_hooks.rs::a_lisp_hook_runs_on_its_event_until_disabled_removed_or_reloaded`, `core/tests/help.rs::describe_variable_shows_a_hook_its_arguments_and_what_runs_on_it` |
| R30, R31 | `core/tests/modes.rs::a_mode_command_toggles_and_takes_emacs_s_argument`, `core/tests/modes.rs::a_mode_is_a_setting_setopt_setq_local_and_describe_variable_see`, `core/tests/modes.rs::the_core_modes_keep_their_commands_keys_and_settings` |
| R32 | `core/tests/modes.rs::a_mode_runs_its_hook_and_describe_mode_lists_it`, `tests/integration/tests/lisp_hooks.rs::a_lisp_minor_mode_has_its_command_setting_and_hook_and_its_body_runs` |
| R33 | `tests/integration/tests/lisp_prompts.rs::choices_read_back_as_symbols_and_lighters_show_in_the_mode_line` |
| R34 | `core/tests/hooks_modes.rs::a_global_mode_may_be_on_from_the_start_and_a_buffers_may_not`, `core/tests/modes.rs::a_mode_the_lisp_defines_is_kept_by_the_core_and_goes_at_reload`, `core/tests/modes.rs::a_mode_defined_in_rust_is_kept_by_the_core_and_goes_with_its_package` |
| R35 | `core/tests/hooks_modes.rs::a_minor_modes_body_is_the_rest_of_its_command`, `tests/integration/tests/hooks_modes.rs::a_minor_modes_body_runs_in_its_command_then_its_hooks_and_after_hook`, `lisp/control/tests/control-test.rkt::"define-minor-mode declares a mode whose body runs in its command (decision 0123)"` |
| R36 | `lisp/control/tests/control-test.rkt::"a minor mode's name reads it and runs it; #'NAME and a quoted name are commands"` |
| R40 | `core/tests/emacs_pieces.rs::a_mode_needs_a_parent_that_is_one_and_cannot_derive_from_itself`, `lisp/control/tests/control-test.rkt::"define-derived-mode declares a major mode with its parent, name and layer"`, `core/tests/use_package.rs::a_lazy_packages_major_mode_replaces_its_stub` (a stub gives way, a command does not) |
| R42, R43 | `core/tests/emacs_pieces.rs::a_mode_derives_its_language_layers_and_hooks_from_its_parents`, `core/tests/emacs_pieces.rs::files_get_their_languages_modes_with_parents_and_the_mode_line_is_unchanged`, `tests/integration/tests/emacs_pieces.rs::a_derived_mode_chains_to_its_parents_and_files_get_it_from_auto_mode_alist` |
| R44 | `core/tests/emacs_pieces.rs::a_lisp_mode_with_a_body_runs_it_as_part_of_its_command` |
| R45 | `core/tests/emacs_pieces.rs::auto_mode_alist_takes_pairs_of_a_regexp_and_a_mode`, `core/tests/emacs_pieces.rs::a_literate_agda_file_is_in_agda2_mode_and_highlighted_as_its_text` |
| R46 | `core/tests/emacs_pieces.rs::prose_is_text_mode_and_its_derived_modes`, `core/tests/emacs_pieces.rs::the_buffers_edom_writes_have_special_modes_with_hooks` |
| R47 | `core/tests/emacs_pieces.rs::a_lisp_mode_goes_at_reload_and_its_buffers_have_none` |
| R50 | `core/tests/emacs_pieces.rs::keyboard_quit_cannot_be_advised`, `core/tests/emacs_pieces.rs::a_command_not_defined_yet_may_be_advised`, `core/tests/advice.rs::advice_of_the_same_name_from_the_same_package_replaces_it` |
| R51, R52 | `core/tests/emacs_pieces.rs::advice_runs_outermost_by_depth_then_newest`, `core/tests/emacs_pieces.rs::an_advised_native_command_is_handed_to_the_lisp_with_its_advice_newest_first`, `tests/integration/tests/emacs_pieces.rs::advice_runs_around_a_native_command_until_disabled_removed_or_reloaded` |
| R53 | `lisp/control/tests/control-test.rkt::"advice combines as Emacs's: the newest outermost, :after keeps the value"`, `tests/integration/tests/lisp_prompts.rs::advice_combinators_and_depth`, `lisp/control/tests/control-test.rkt::"advice-add on a function this Lisp defined runs around every call to it"`, `tests/integration/tests/emacs_pieces.rs::a_lisp_function_is_advised_where_it_is_called` |
| R54 | `tests/integration/tests/emacs_pieces.rs::an_override_cannot_do_more_than_the_command_it_replaces`, `tests/integration/tests/emacs_pieces.rs::before_and_after_advice_on_a_lisp_command_are_one_undo_step_with_it` |
| R59 | `core/src/lisp_settings.rs::tests::program_is_not_a_lisp_setting_type`, `core/tests/lisp_settings.rs::define_setting_takes_cons_and_refuses_program`, `lisp/control/tests/control-test.rkt::"define-setting takes a pair type; program is not a type it sends"` |
| R60 | `core/tests/special_and_yank.rs::a_derived_modes_keys_beat_its_parents_whatever_the_order_of_definition` |
| R45, R61 | `core/tests/emacs_pieces.rs::auto_mode_alist_matches_the_whole_path` |
| R56, R58 | `core/tests/emacs_pieces.rs::advice_of_a_disabled_package_does_not_run_and_reload_forgets_it_all`, `lisp/control/tests/control-test.rkt::"advice the core says is off does not run"` |
| R58 | `core/tests/advice.rs::describe_function_names_each_pieces_adder_and_source` |

Rules no test checks yet:

- R3 (an apply function's failure puts the old value back) is exercised only by the
  settings with checks (`fill-column`, `key-repeat`), not named alone.
- R7's preference among packages whose names prefix one another.
- R24's `Error in HOOK (FUNCTION)` message (the runtime's client tests produce it but no test
  is named for it).
- R26 (a command added to a hook; a mode turned on) beyond the Lisp unit tests.
- R31's messages.
- R33's order by name and the `…` of `mode-line-collapse-minor-modes`.
- R55 (depth out of range refused by the runtime).
- R57 (an advised native command without a Lisp runtime).

### Rules added in the hardening pass

| Rule | Test |
|---|---|
| R62 | `core/tests/emacs_pieces.rs::a_settings_value_is_at_most_a_mebibyte_and_32_lists_deep` (core settings; the size is counted, not printed) |
| R63 | `core/tests/emacs_pieces.rs::a_hook_runs_at_most_256_functions_for_a_buffer` |
| R64 | `core/tests/hooks_modes.rs::a_mode_hook_that_turns_its_mode_on_again_runs_eight_deep_not_for_ever` (Lisp handlers, the host played by the test; native handlers by reading) |
| R65 | `core/tests/emacs_pieces.rs::a_command_takes_at_most_64_pieces_of_advice_and_a_chain_32_modes` |
| R66 | `core/tests/emacs_pieces.rs::lisp_defines_at_most_1000_major_modes`, `core/tests/hooks_modes.rs::lisp_defines_at_most_1000_minor_modes` |
| R70 | `lisp/runtime/tests/tree-test.rkt::"a hook's run cancelled while it is still queued never runs (protocol 6, cancel)"`, `tests/integration/tests/owner_config.rs::restart_lisp_forgets_what_only_the_old_runtime_defined` |
| R74 | `core/tests/emacs_pieces.rs::advice_of_a_disabled_package_does_not_run_and_reload_forgets_it_all` (removal) |
| R75 | `core/tests/principals.rs::a_guarded_package_sets_only_its_own_settings` (another package's setting only) |
| R76 | `core/tests/principals.rs::a_guarded_package_advises_only_its_own_commands` (command advice; function advice is the runtime's), `core/tests/advice.rs::a_package_advises_another_principals_command_or_function_only_with_an_advise_grant` |
| R77 | `core/tests/principals.rs::a_timer_runs_only_its_starters_own_function` (timers) |

Untested (11): R67, R68, R69, R71, R72, R73, R75 (core settings), R77 (hooks), R78,
R79, R80.

### Rules added in the second hardening pass (2026-11-21)

| R81, R82 | `lisp/control/tests/principals-test.rkt::"a guarded package sees and removes only its own hook functions"`, `::"a guarded package removes and lists only its own advice"` (removing another's answers #f, as spec/lisp/control-library.md R121 says, not `not-allowed`) |
| R83 | `core/tests/principals.rs::setq_local_from_a_guarded_package_sets_only_its_own_settings` |
| R78 | `core/tests/principals.rs::a_secrets_length_and_timing_reach_nobody` |

Untested (2): R84, R85 (a cross-reference).

### Rules added in the third hardening pass (2026-11-22)

| Rule | Test |
|---|---|
| R86 | Untested. |
| R87 | Untested. |

### Rules added in the tenth pass (2026-11-24)

| Rule | Test |
|---|---|
| R88 | `tests/integration/tests/boundary.rs::work_the_owners_code_leaves_in_a_guarded_chain_keeps_the_chain` (hook functions and timers; watchers by reading) |
| R89 | Untested through a host with a list of packages (the code: `known_package` in the `subscribe` handler). |
| R90 | `lisp-host/src/boundary_tests.rs::a_guarded_package_cannot_fill_a_hook` |
| R91 | `lisp-host/src/host.rs::sandbox_tests::the_owners_settings_reach_no_other_principal` (R59's half); R57's half by spec/security/principals.md's R57 tests. |

### Regressions

- Derived modes' keys depended on the order the modes were defined (49f3745c): R60, and
  spec/keymaps.md R29, R73.
- A Lisp setting could name a program edom runs (157f4b60, abae9cf5): R5, R59.
- `auto-mode-alist` matched only the file's name (157f4b60): R61.
- A hook run cancelled while it waited still ran, and a restart kept what the old runtime
  defined (bad434ef): R28, R70.
- Guarded Elisp lambdas in hook lists ran as the owner (20352f54, SEC-0105): R77.
- A guarded package set another package's settings, remote control's grants among them
  (8b85bfc3, SEC-0091): R75.

### Tests to tag

These tests check a rule of this file but carry no `spec: input/settings-hooks-modes#Rn` comment (test file: test (rules)):

- `core/tests/emacs_pieces.rs`: `a_local_hook_runs_first_for_its_buffer_only_and_goes_with_it` (R21), `a_mode_needs_a_parent_that_is_one_and_cannot_derive_from_itself` (R40), `a_mode_derives_its_language_layers_and_hooks_from_its_parents` (R42, R43), `files_get_their_languages_modes_with_parents_and_the_mode_line_is_unchanged` (R42, R43), `a_lisp_mode_with_a_body_runs_it_as_part_of_its_command` (R44), `auto_mode_alist_takes_pairs_of_a_regexp_and_a_mode` (R45), `a_literate_agda_file_is_in_agda2_mode_and_highlighted_as_its_text` (R45), `prose_is_text_mode_and_its_derived_modes` (R46), `the_buffers_edom_writes_have_special_modes_with_hooks` (R46), `a_lisp_mode_goes_at_reload_and_its_buffers_have_none` (R47), `keyboard_quit_cannot_be_advised` (R50), `a_command_not_defined_yet_may_be_advised` (R50), `advice_runs_outermost_by_depth_then_newest` (R51, R52), `an_advised_native_command_is_handed_to_the_lisp_with_its_advice_newest_first` (R51, R52), `advice_of_a_disabled_package_does_not_run_and_reload_forgets_it_all` (R56, R58).
- `core/tests/help.rs`: `list_settings_sets_for_the_session_and_copies_the_setopt_form` (R9), `describe_variable_shows_a_hook_its_arguments_and_what_runs_on_it` (R20, R27, R28).
- `core/tests/hooks_modes.rs`: `a_hook_names_the_buffer_it_is_of` (R21), `a_command_runs_in_a_buffer_keys_do_not_act_on_and_the_old_one_is_current_again` (R23), `lisp_post_command_hook_hears_the_owners_commands_not_what_lisp_runs` (R25), `a_global_mode_may_be_on_from_the_start_and_a_buffers_may_not` (R34), `a_minor_modes_body_is_the_rest_of_its_command` (R35).
- `core/tests/key_repeat.rs`: `the_setting_comes_from_a_command_and_a_default_does_not_override_it` (R6).
- `core/tests/lisp_settings.rs`: `a_local_setting_has_a_value_per_buffer` (R2), `a_package_setting_is_typed_set_read_and_described` (R8), `an_elisp_option_is_a_setting_of_its_package` (R8), `reload_init_forgets_the_settings_no_file_defines_again` (R10), `disabling_the_package_takes_its_settings_away_and_enabling_brings_them_back` (R12).
- `core/tests/modes.rs`: `a_mode_command_toggles_and_takes_emacs_s_argument` (R30, R31), `a_mode_is_a_setting_setopt_setq_local_and_describe_variable_see` (R30, R31), `the_core_modes_keep_their_commands_keys_and_settings` (R30, R31), `a_mode_runs_its_hook_and_describe_mode_lists_it` (R32), `a_mode_the_lisp_defines_is_kept_by_the_core_and_goes_at_reload` (R34), `a_mode_defined_in_rust_is_kept_by_the_core_and_goes_with_its_package` (R34).
- `core/tests/settings.rs`: `values_are_checked_against_their_types_with_errors_naming_them` (R1), `the_kinds_check_and_name_themselves` (R1), `a_buffer_has_its_own_value_of_a_buffer_setting` (R2), `setopt_sets_core_settings_and_records_the_place` (R4), `setopt_sets_a_package_setting_before_the_package_is_there` (R7), `the_set_commands_are_aliases_of_the_settings` (R7), `describe_variable_says_a_core_setting` (R9), `reload_init_resets_what_the_init_files_no_longer_set` (R10).
- `core/tests/use_package_keywords.rs`: edom-helia's a_fetched_packages_code_cannot_name_a_program_and_the_owners_can (R5).
- `lisp/control/tests/control-test.rkt`: `"setopt sets the core's and the packages' settings, saying where"` (R4), `"a package's settings are named PACKAGE-NAME (decision 0133)"` (R8), `"define-setting declares a typed setting and binds its name to its value"` (R8), `"a local hook needs a buffer, and belongs to it"` (R22), `"define-minor-mode declares a mode whose body runs in its command (decision 0123)"` (R35), `"a minor mode's name reads it and runs it; #'NAME and a quoted name are commands"` (R36), `"define-derived-mode declares a major mode with its parent, name and layer"` (R40), `"advice combines as Emacs's: the newest outermost, :after keeps the value"` (R53), `"advice-add on a function this Lisp defined runs around every call to it"` (R53), `"advice the core says is off does not run"` (R56, R58).
- `tests/integration/tests/emacs_pieces.rs`: `a_local_hook_runs_for_its_buffer_only_and_goes_with_it` (R21), `a_derived_mode_chains_to_its_parents_and_files_get_it_from_auto_mode_alist` (R42, R43), `advice_runs_around_a_native_command_until_disabled_removed_or_reloaded` (R51, R52), `a_lisp_function_is_advised_where_it_is_called` (R53), `an_override_cannot_do_more_than_the_command_it_replaces` (R54), `before_and_after_advice_on_a_lisp_command_are_one_undo_step_with_it` (R54).
- `tests/integration/tests/hooks_modes.rs`: the distribution's emacs_names_of_keymaps_bind_and_refused_registrations_are_said (R22), `a_hooks_functions_have_its_buffer_current_edit_it_and_run_commands` (R23), `post_command_hook_runs_once_a_command_and_not_for_what_its_functions_run` (R25), `a_minor_modes_body_runs_in_its_command_then_its_hooks_and_after_hook` (R35).
- `tests/integration/tests/lisp_hooks.rs`: `a_lisp_hook_runs_on_its_event_until_disabled_removed_or_reloaded` (R20, R27, R28), `a_lisp_minor_mode_has_its_command_setting_and_hook_and_its_body_runs` (R32).
- `tests/integration/tests/lisp_prompts.rs`: `choices_read_back_as_symbols_and_lighters_show_in_the_mode_line` (R33), `advice_combinators_and_depth` (R53).
- `tests/integration/tests/lisp_settings.rs`: `an_elisp_librarys_options_are_its_packages_settings_and_its_variables_follow` (R11), `a_lisp_package_setting_is_typed_read_at_once_described_and_kept_with_its_package` (R11).
- `tests/integration/tests/owner_config.rs`: the distribution's setopt_in_the_init_file_sets_settings_that_reload_init_takes_back (R10), `reload_init_keeps_a_setting_the_owner_changed_by_command` (R10).

## 10. Divergences

- **Lighter order.** Emacs shows lighters in `minor-mode-alist` order (newest first by
  default); edom shows them sorted by mode name (R33).
- **`mode_arg` and nil.** In the core, `()` as a mode command's argument turns the mode off
  (`yes_no`); in Lisp `(M nil)` turns it on (R36), as Emacs's mode functions do when called
  from Lisp. Both are documented; a caller of `run-command` with `'()` gets the core's
  meaning.
- **Hook depth.** Emacs's `add-hook` DEPTH orders hook functions; edom refuses any DEPTH but
  `#f` (R22), and orders by local first, then the order added.
- **Bounds on values, handlers, chains, advice and modes (R62 to R66)** Resolved:
  `set_setting` and `set_setting_local` refuse a value past 1 MiB or 32 lists, `lisp_add_hook`
  a 257th function for a buffer, `lisp_advise` a 65th piece, a major mode a chain past 32,
  and Lisp a 1001st minor or major mode.
- **A hook running itself (R64)** Resolved: a native run counts the runs of the same hook for
  the same buffer on the stack, and a Lisp run carries its depth (`LispHookCall::depth`,
  set from the run whose functions made the `run-command`, `Editor::set_hook_cause`); the
  ninth is not run and the error is said.
- **Guarded packages advised any command (R76).** Resolved (security round 2) for
  command advice: `lisp_advise` refuses a guarded package's advice of a command it did
  not define (`not-allowed`). Advice of a runtime function (`AdviceKind::Function`) is the
  runtime's to hold and is not checked here.
- **Change summaries of a secret prompt reach the runtime (R78).** Resolved (security round 3, SEC-0137): `note_summary` queues none for a concealed buffer. Tested: `core/tests/principals.rs::a_secrets_length_and_timing_reach_nobody`. As first found: `note_summary`
  (`core/src/batch.rs:542`) queues a summary for every logged transaction, the concealed
  minibuffer's included, and `send_hooks` (`lisp-host/src/host.rs:759`) sends them to the
  `after-change-functions` handlers: the text stays refused (queries on a concealed buffer
  fail), but the number and timing of the keys typed into a password prompt do not.
- **What a change of major mode resets (R73)** is not specified: Emacs's
  `kill-all-local-variables` resets buffer-local values and local hooks; whether edom does
  is not stated here nor checked by a test.
- **A failing mode body (R67)**: what state the mode is left in is not checked by a test;
  the rule is the requirement.

### Found in the second hardening pass (2026-11-21)

- **Checked: the resolved R62 to R66 and R76 hold in the code.** `check_size`
  (`core/src/settings.rs:64`), `lisp_add_hook`'s count (`core/src/package/hooks.rs:622`),
  `lisp_advise`'s count and its refusal of another's command (`core/src/advice.rs:139` to
  `167`), and `LISP_MODES_MAX` (`core/src/mode.rs:39`). R78's divergence is still open; the
  line is now `core/src/batch.rs:578`.
- **A guarded package removes the owner's hook functions and advice (R81, R82).** Resolved (security round 3, SEC-0132), reproduced: the runtime's `remove-hook`, `hook-functions`, `advice-remove`, `advice-mapc` and named advice keep to the caller's own when it is guarded. Tested: `lisp/control/tests/principals-test.rkt`. As first found:
  `remove-hook` (`lisp/runtime/api.rkt:863` to `878`) removes whatever entry matches the
  function, whoever added it; `hook-functions` (`lisp/runtime/api.rkt:880` to `886`) hands
  every principal's procedures to any caller, so a guarded package can take the owner's
  closure off `before-save-hook` or `after-save-hook`; a function added by command name
  (`'my-check`) is removed by naming it. `advice-remove`
  (`lisp/runtime/api.rkt:974` to `990`) likewise, and `advice-add` with a `name` property
  another's advice holds removes that advice first (`lisp/runtime/api.rkt:961`). Only
  `check-unconfined!` guards them, which stops confined principals, not guarded packages.
  The core's `lisp_remove_hook` and `lisp_unadvise` (`core/src/package/hooks.rs`,
  `core/src/advice.rs`) take any handler id the runtime sends.
- **Resolved (security round 3, SEC-0133), reproduced:** `setq-local` for a principal other than the owner sets only a setting its code or package defined or a mode it defined, and only in the invocation's buffer (`setting_is_principals`). Tested: `core/tests/principals.rs::setq_local_from_a_guarded_package_sets_only_its_own_settings`. As first found: **`setq-local` is open to every principal for every buffer-scoped setting (R83, against
  R75).** `setq-local` is in `EDITS_ONLY` (`core/src/principal.rs:176`), and its body
  (`core/src/settings.rs:704` to `718`) refuses a principal only on a concealed buffer or an
  owner-only prompt's; `set_setting_local` checks no package. So a guarded package (or
  remote control) sets the owner's `fill-column`, `comment-syntax`, turns `auto-revert-mode`
  off or `jinx-mode` on, or sets another package's buffer-local Lisp setting, in any buffer
  it names by id.

### Found in the third hardening pass (2026-11-22)

- **`focus-in-hook` never runs with one frame (R86).** Resolved (fourth round), untested (the shell's window events): on `Focused(true)` for the frame that is focused already the shell calls `Editor::focus_returned`, which runs `focus-in-hook` and the look at files changed meanwhile, as focusing another frame does. As found: The shell calls `focus_frame` on
  `Focused(true)` only when the frame is not the editor's focused one
  (`shell/src/app.rs:1854-1858`), and `focus_frame` returns before `frame_focused` when it
  is (`core/src/frame.rs:264-266`, `frame_focused` at `:279`, the hook and the look at
  `core/src/package/mod.rs:1726-1731`). Coming back to edom's only window runs neither the
  hook nor the auto-revert look; the next look is the interval's. Found by reading.
- **R87:** no divergence found beyond keymaps' R99 (a request with no live invoke and no
  package is the owner's, `lisp-host/src/host.rs:332-345`); by reading, only a runtime at
  version 12 or later is sent `load-package` (`lisp-host/src/host.rs:690`).
- **Rechecked:** R81 to R83 and R78's fixes are there (`own-or-owner?` in
  `lisp/runtime/api.rkt`, `setting_is_principals` `core/src/principal.rs:443`).

### Ninth pass (2026-11-24)

- **R75 to R78, R83, R5, R23, R64: the tests do not cross the boundary.** Their tests
  (`core/tests/principals.rs`'s `a_guarded_package_sets_only_its_own_settings`,
  `a_guarded_package_advises_only_its_own_commands`,
  `a_timer_runs_only_its_starters_own_function`, `a_secrets_length_and_timing_reach_nobody`,
  `setq_local_from_a_guarded_package_sets_only_its_own_settings`;
  `core/tests/use_package_keywords.rs::a_fetched_packages_code_cannot_name_a_program_and_the_owners_can`;
  `core/tests/hooks_modes.rs`'s mode-hook and buffer tests) call the core with the
  principal or package named (`run(.., Who::PackageTimer, ..)`, `lisp_add_hook` and
  `lisp_advise` with a package, `with_principal`). Only R81 and R82 are checked through
  the runtime (`lisp/control/tests/principals-test.rkt`). R87 rests on the host naming the
  package or the floor for every request; no test of R75 to R78 sends `setting`,
  `advise` or `timer-start` from the sandbox runtime with no invoke or no package, which
  is the case the eighth pass found answered as the owner's for `query`
  (spec/security/principals.md D23). Found by reading.


### Tenth pass (2026-11-24)

- **An owner's command run for another principal leaves hook functions that run as the
  owner (R88, R77; spec/security/principals.md R38, D31; low to medium).** The runtime
  runs a Lisp command's code as the command's package (`call-as-package (command-package
  name)`, `lisp/runtime/client.rkt:1430`), the owner's for an init file's command, whoever
  ran it; `add-hook` records `(current-package)` (`lisp/runtime/api.rkt:872`), and the
  handler is called as that package at every later run
  (`lisp/runtime/client.rkt:1192-1208`). The host serves the hook run's requests by the
  package they name (`principal_of`, `lisp-host/src/host.rs:536-554`), so a request naming
  the init file outside the command's invoke is the owner's. A guarded package that runs
  an owner's command which adds a hook function (with arguments the package chose) has
  that function run as the owner at every later event. The function's code is the
  owner's own; what is held to the package is lost. A setting watcher
  (`on-setting-change!`, `lisp/runtime/api.rkt:1409`) is the same. Found by reading.
- **`subscribe`'s package is not checked (R89; low).** The host stores the package the
  runtime names for a hook function as it comes (`lisp-host/src/host.rs:2007-2012`,
  `package` not passed through `known_package`, which every other registration is:
  `:2112`, `:2212`, `:2248`, `:2405`). An escaped sandbox lists its handler under an init
  file's name: `describe-variable` names the owner, disabling the package does not stop it
  (`disabled_lisp_package_of`, `core/src/timers.rs:262-268`), and the timer check
  (`timer_handler_is_starters`, `core/src/timers.rs:168-183`) counts it the owner's. What
  it runs is still the sandbox's, floored to `(unknown)` there. Found by reading.
- **A guarded package can fill a hook (R90; low).** `lisp_add_hook` refuses the 257th
  function of a hook for a buffer whoever adds it (`core/src/package/hooks.rs:607-635`); a
  guarded package that adds 256 functions to `after-save-hook` makes every later
  `add-hook` of the owner's on it fail (`bad-input`), the owner's init file at its next
  `reload-init` included. Found by reading.
- **R84 and R87 say what the inversion undid (R91; spec).** R84 says every setting is read
  by every principal; spec/security/principals.md#R59 (round 9, the owner's decision) says
  the owner's settings are read by nobody else, and the code follows R59
  (`core/src/lisp_settings.rs`). R87 says a request that names no package is the owner's;
  since protocol 21 it is `(unknown)`'s (`lisp-host/src/host.rs:552-553`). Both rules are
  stale text, not a fault in the code.
- **A mode body run outside a command runs as the mode's definer, whoever gave the buffer
  its mode (spec/security/principals.md R49.4; low).** Inside a command, the mode body is
  handed on as the rest of the command (`core/src/editor.rs:1753-1758`) and runs for the
  command's principal (`lisp-host/src/host.rs:1772-1776`, `:1804-1806`). A buffer given a mode outside a
  command (a file remote control's `open` visited, `core/src/remote_control.rs:1347`) has
  its body run by the session after remote control is served
  (`lisp-host/src/session.rs:1026-1027`, `:929-936`), with no principal: as the owner for
  the owner's modes. R49 lists a mode body among the deferred work that keeps its
  principal. The body is the owner's code on a file the client chose, as a
  `find-file-hook` function would be; the rule or the code is to be changed to agree.
  Found by reading.
- **Rechecked, holds:** timers start and cancel only the starter's own function and are
  checked again when due (`core/src/timers.rs:168-183`, `:255-259`, `:336-345`, `:398-406`);
  a timer's run is a hook's run whose requests are each function's package's
  (`lisp-host/src/host.rs:1223-1233`, `Live::hook_run` with `by_function`), so a guarded
  package's timer in the owner's runtime acts as the package (round 9's
  `tests/integration/tests/boundary.rs::a_guarded_packages_hook_and_timer_in_the_owners_runtime_act_as_the_package`
  crosses the boundary). R75 to R78 and R83 still have no test through the host.

### Round 10 (2026-11-25)

- **Hook functions an owner's command leaves for another principal** Resolved (SEC-0167):
  they keep the chain they were added in, and so do setting watchers; the `subscribe` the
  owner's code sends in a chain is listed under the chain's principal. Tested by R88's test.
- **`subscribe`'s package** Resolved: taken through `known_package`.
- **A guarded package can fill a hook** Resolved: at most `HOOK_HANDLERS_PER_PRINCIPAL`
  (64) functions of one hook per principal other than the owner. Tested by R90's test.
- **R84 and R87** Stand as R91 reads them (spec text).
- **A mode body run outside a command** Resolved: see
  [principals](../security/principals.md) D41.
