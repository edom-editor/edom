# The package system

Written from the code as of 2026-11-21: `core/src/package/{mod,lisp,hooks,store,use_package}.rs`,
`packages/api`, `packages/dist`, `lisp/control/main.rkt` (`define-package`, `use-package`),
`lisp/runtime/package.rkt` (store packages, `#:config`), `lisp/runtime/client.rkt`
(`load-package`), `lisp/elisp-lite/package.rkt` (Elisp libraries as packages) and
`lisp-host/src/host.rs`. The wire messages are specified in
[`docs/reference/protocol.md`](../../reference/protocol.md) (version 19); this file says what
they mean for packages.

## 1. Scope

This part is responsible for:

- the **registry** of packages: native packages compiled into edom, Lisp packages
  (`#lang control` files that call `define-package`) and Elisp packages (Elisp libraries loaded
  by elisp-lite), each enabled, disabled and configured by name;
- the **native package contract**: the manifest, `enable`, `disable`, `on_set`, what is
  recorded against a package and taken back, the programs it may run, and the package API
  facade (`edom_api::Ed`) and its version;
- **package settings** (`PACKAGE-KEY` names, checking against the manifest, values kept
  before a package is known);
- **`use-package`**: declarations, fetching with git into the store, the lock file, content
  hashes, trust, dependencies (`#:depends`, `Package-Requires:`, `package-recipes`), lazy
  loading, the maintenance commands, and what `reload-init` does to all of it.

It is not responsible for: the guard a loaded Lisp package runs under, principals and how the
runtime loads a file (see [`../lisp/runtime.md`](../lisp/runtime.md)); the control Lisp's
other forms (`define-command`, `define-setting`, `add-hook`, modes; see
[`../lisp/control-language.md`](../lisp/control-language.md) and
[`../lisp/control-library.md`](../lisp/control-library.md)); elisp-lite's language and its
analysis of a library (see [`../lisp/elisp-lite.md`](../lisp/elisp-lite.md)); the grants file,
its seal and grant questions in general (the security part); the keymap, mode, hook, face and
mode-line machinery a package registers into (their own parts).

## 2. Terms

- **Package**: a unit in the registry with a name, a kind (`native`, `lisp`, `elisp`), a
  version, a summary, an enabled flag and an optional error.
- **Native package**: an `edom_api::package::NativePackage`, a Rust crate under `packages/`
  registered by the front end.
- **Lisp package**: a package the Lisp runtime declared with protocol 9's `define-package`,
  of kind `lisp` (a `#lang control` file) or `elisp` (an Elisp library).
- **Source** (of a Lisp package): the name the runtime's loader gives the file that declared
  it; the principal of its commands. For a package of the store it is the declared name.
- **Record**: what a native package registered while its code ran (commands, modes, layers,
  bindings in other layers, keymap bindings, remaps, unbindings, unremappings, state types),
  plus its hooks, faces, mode-line segments and input methods, which their own registries key
  by package.
- **Declaration**: one `(use-package NAME ...)` as the core receives it
  (`use-package-declare`).
- **Store package**: a declared package with `#:source` (fetched with git) or `#:load-path`
  (a local directory). **Built-in declaration**: one with neither.
- **Store**: the directory fetched packages are kept in; `None` in a run that has none.
- **Checkout**: `STORE/NAME/COMMIT/`, the files of one commit.
- **Content hash**: `sha256:HEX` over a checkout's listing (section 5).
- **Trust**: the grant `(NAME, code, CONTENT-HASH)` in the grants file (or for the session).
- **Trigger**: a command, mode or hook that loads a lazy store package at first use.
- **Stub**: a native command standing in for a trigger command until the package loads.
- **Owner-declared**: declared by the owner's init (not only as a dependency).
- **Phase** of a store package: `Waiting`, `Fetching`, `Ready`, `Failed(why)`, `Deleted`.
  **Load**: `No`, `Loading`, `Loaded`, `Failed(why)`.
- **Init done**: the runtime's `ready` has arrived since the last `reload-init`.

## 3. Interface

### 3.1 Commands

No command has a default key.

| Command | Effect | Arguments | Contract |
|---|---|---|---|
| `list-packages` | local | none | Shows `*Packages*` with the text of R17. |
| `package-enable` | external | NAME (string or symbol), or none to read one of the disabled packages | `Editor::package_enable`; echoes `Package NAME enabled`. |
| `package-disable` | external | NAME, or none to read one of the enabled packages | `Editor::package_disable`; echoes `Package NAME disabled`. |
| `package-set` | external | PACKAGE (string), KEY (string or symbol), VALUE (default nil), optional FILE:LINE | `Editor::package_set_at`. PACKAGE `""` is the core. |
| `use-package-declare` | external | the 14 positional arguments of R31 | What the control Lisp's `use-package` sends. |
| `package-install` | external | NAME, or none to read a declared store package | R74. |
| `package-update` | external | NAME, or none to read one | R75. |
| `package-update-all` | external | none | `package-update` of every declared store package, in name order; stops at the first error. |
| `package-rollback` | external | NAME, or none to read one | R76. |
| `package-delete` | external | NAME, or none to read one | R77. |
| `package-autoremove` | external | none | R78; echoes `Removed A, B` or `No package to remove`. |
| `package-trust` | external | NAME, or none to read one | R79. |

A command that reads a declared store package with no argument fails with
`use-package-error` "No package is declared with use-package and a #:source" when none is
declared; its prompt has category `packages` and requires a match.

### 3.2 Settings (core settings, global)

| Setting | Type | Default | Contract |
|---|---|---|---|
| `package-fetch-timeout` | `int` | `120` | Seconds each run of git may take (R43). Values below 1 are taken as 1. |
| `package-recipes` | `(list-of (list-of any))` | nil | `("NAME" "SOURCE" ["PIN"] [(POWER ...)])` entries: where an Elisp library a `Package-Requires:` names is fetched from (R62), and what it asks for when its header does not say (R117). |

A native package's own settings are declared in its manifest and named `PACKAGE-KEY` (R13).

### 3.3 Rust API (`edom_api`, `edom_core::package`)

- `PACKAGE_API_VERSION: u32` = **23**: the facade's version; `Manifest::api` is checked
  against it (R1).
- `Manifest { name, version, summary, api, enabled_by_default, programs, program_paths,
  hosts, paths, settings, depends }`; `Manifest::new(name, version, summary)` gives
  `api = PACKAGE_API_VERSION`, `enabled_by_default = true` and empty lists.
- `SettingSpec::new(name, kind, default, doc)`, `.local()` (scope `Buffer`),
  `.programs_for(&[packages])`; `SettingSpec::check(&Value) -> Result<Value, String>`.
- `SettingKind`: `Bool`, `Int`, `Number`, `Str`, `Path`, `Choice(&[..])`, `Size`,
  `ListOf(&kind)`, `Or(&[kinds])`, `Cons(&car, &cdr)`, `Any`, `Program` (R11).
- `edom_api::package::NativePackage { manifest: fn() -> Manifest, enable: fn(&mut Ed) ->
  Result<(), WireError>, disable: Option<fn(&mut Ed)>, on_set: Option<fn(&mut Ed, &str) ->
  Result<(), WireError>> }`.
- `edom_api::host::{register, native, ed, with_ed}`: for front ends and tests only (R16).
- `edom_packages::{builtin, register_builtin, editor}`: the list of compiled-in packages, in
  registration order (agda, lsp, dired, envrc, helia, jinx, vc, majutsu, magit, wgrep,
  bookmark, marginalia, remote-control).
- `Editor::register_package`, `package_enable`, `package_disable`, `package_set`,
  `package_set_at`, `package_setting`, `package_setting_spec`, `split_setting_name`,
  `packages() -> Vec<PackageInfo>`, `package_enabled`, `package_dependents`,
  `package_of_command`, `define_lisp_package(LispManifest) -> Result<bool, _>`.
- use-package: `Editor::set_package_store(Option<PathBuf>)`, `package_store`,
  `use_package(Declaration)`, `declaration_of(&[Value], home)`, `use_packages_init_loaded`,
  `take_package_loads() -> Vec<PackageLoad>`, `package_loaded(name, Result)`,
  `take_lazy_calls`, `run_lazy_call`, `trust_package(name, content, always)`,
  `package_trusted`, `package_trust_question`, `fetched_info(name) -> Option<FetchedInfo>`,
  `packages_fetching`, `package_fetch_step`, `package_install`, `package_update`,
  `package_rollback`, `package_delete`, `package_autoremove`, `package_trust_again`,
  `is_lazy_stub`.

**The facade `edom_api::Ed`** is all a native package may use of the editor. Its methods are
grouped in one `impl` block per file of `packages/api/src/ed/`:

| Group (file) | What |
|---|---|
| package (`package.rs`) | `package_state`, `set_package_state`, `package_enabled`, `packages`, session facts (`noninteractive`, `user_data_dir`, `init_done`) |
| commands (`command.rs`) | `define_command`, `advise_command`, `command`, `run_command_with_args`, `where_is` |
| settings (`setting.rs`) | `setting::<T>`, `setting_value`, `setting_spec`, `set_setting` |
| keys (`keys.rs`) | `keys`, `unbind_key`, `bind_keymap`, `command_remapping`, `define_layer`, `alias_layer`, evil's states |
| hooks and services (`hook.rs`) | `add_hook::<E>`, `provide::<S>`, `run_hook::<E>`, `providers::<S>`, `event`, `hook_functions` |
| modes (`mode.rs`) | `define_mode`, `define_major_mode`, `set_major_mode`, `mode_on`, `major_mode`, `derived_mode_p` |
| buffers (`buffer.rs`) | `buffer`, `buffers`, `create_buffer`, `draw_buffer`, `switch_to_buffer`, ... |
| text (`text.rs`) | `apply_ops`, `edit`, `set_point`, ranges, the kill ring, journals, input methods |
| files and projects (`file.rs`) | `visit_file`, `save_buffer`, `project_root`, project environments, trust |
| windows (`window.rs`) | windows, workspaces, popups, `define_face`, `define_mode_line_segment`, the theme |
| prompts and messages (`prompt.rs`) | `prompt`, `confirm`, pickers, transients, exports, `set_message` |
| processes (`process.rs`) | `start_process_to`, `process_send`, `make_progress_reporter`, `cancel_progress`, the waker |
| the web (`web.rs`) | `browse`, `web_open`, `web_capture_pdf`, profiles |
| capabilities (`capability.rs`) | `broker()`: files, network, processes, secrets, trust, grants, waker, `may_run` |

The method lists above name the main members; the files are normative.

### 3.4 Lisp forms (control Lisp)

- `(define-package NAME [#:version EXPR] [#:description EXPR] [#:depends (DEP ...)]
  [#:powers (POWER ...)] [#:exports (#:commands (NAME ...) #:modes (NAME ...))]
  [#:provides (FEATURE (FEATURE #:settings ((UPSTREAM OWN) ...)) ...)])`, each keyword at
  most once; `#:powers`, `#:exports` and `#:provides` are read as text (R117, R119, R120)
  and only their shape is checked when the file runs. DEP is `NAME` or `(NAME ["VERSION"] [#:source "S"] [#:pin "P"])`.
  `#:version` defaults to `"0"`, `#:description` to `""`; both must evaluate to strings.
  Sends protocol 9's `define-package` with kind `lisp` and the DEP names only.
- `(use-package NAME KEYWORD-ARG ...)`, section 4.6.
- `(package-enable NAME)`, `(package-disable NAME)`: NAME a symbol or string; run the
  commands of the same names.
- `(packages)`: every package as `(name kind version enabled? ((key value) ...))`, the
  `packages` query; in a command.
- `(elisp-package PATH ...)` and `--package` files: see [`../lisp/elisp-lite.md`](../lisp/elisp-lite.md)
  and [`../lisp/runtime.md`](../lisp/runtime.md); an Elisp library declares itself as in R26.

### 3.5 Wire messages used

`define-package` (Lisp to core, v9), the `packages` query (v7), `package-enable`,
`package-disable`, `package-set` and `use-package-declare` as `run-command`s, `load-package`
(core to Lisp, v12) and `package-loaded` (Lisp to core, v12). Normative shapes:
[`protocol.md`](../../reference/protocol.md) sections `define-package`, `load-package`,
`package-loaded`.

## 4. Behaviour

### 4.1 Native packages: registration and the API version

- **R1.** `register_package` MUST evaluate the manifest once. A package whose name is already
  registered MUST be ignored (the first registration stays). A package whose `manifest.api`
  differs from `PACKAGE_API_VERSION` MUST be listed, not enabled, with the error `written for
  package API A, this edom has V`; `package-enable` of it MUST fail with kind `package` and
  message `NAME: ` followed by that error.
- **R2.** A registered package MUST be enabled at registration iff its API version matches,
  `enabled_by_default` is true, and the owner has not disabled it by name before (R8). If that
  enabling fails, the echo area MUST say `package NAME: MESSAGE` and registration still
  succeeds.
- **R3.** Of the compiled-in packages, exactly `agda`, `helia` and `remote-control` have
  `enabled_by_default = false`; every other one MUST be enabled in a new session.
- **R4.** The core (`Editor::register_packages`) MUST register each package after every package its manifest's
  `depends` names, and a package's manifest `depends` MUST name exactly the packages whose
  crates its `Cargo.toml` `[dependencies]` names.

### 4.2 Enabling, disabling, the record

- **R5.** `package_enable(NAME)` MUST first drop NAME from the owner's disabled list. If NAME
  is a Lisp package, R23 applies. If it is neither native nor Lisp, it MUST fail with kind
  `package`, `No package named NAME (list-packages)`. Enabling an enabled package MUST do
  nothing.
- **R6.** A native package whose `depends` are not all enabled (native or Lisp) MUST NOT be
  enabled; the call fails with kind `package` and message `NAME needs D1, which is S1; and D2,
  which is S2: enable it first (package-enable)`, S being `disabled` for a registered package
  and `not installed` otherwise; its listed error becomes `needs D1, D2`.
- **R7.** Enabling MUST, in order: mark it enabled with an empty record; set its principal's
  programs (R15) and those of packages it lends programs to; run `enable` as the package (so
  everything registered is recorded against it); then, for each manifest setting with a stored
  value, check the value (R11), store the checked value, and call `on_set(KEY)` if the value is
  neither nil nor the default. Any error in these steps MUST take back everything recorded
  (R9), leave it disabled with the error message as its error, and be returned.
- **R8.** `package_disable(NAME)` of a name that is not registered MUST succeed and remember
  NAME as disabled by the owner, so that a later registration or `define-package` leaves it
  disabled. Of a disabled package it MUST do nothing. Of an enabled package that enabled
  packages depend on, it MUST fail with kind `package`, `NAME is needed by A, B: disable them
  first (package-disable)` (`it` for one). Otherwise it MUST run `disable` as the package, take
  back (R9) and add NAME to the owner's disabled list.
- **R9.** Taking back a native package MUST: remove its modes and commands; unbind each
  binding, keymap binding and remap it made in a layer it did not define, but only where the
  layer still holds what it made; rebind each key and remap it took away where nothing has
  taken the place; remove the layers it defined; forget its hooks, services, faces, mode-line
  segments and input methods; drop its state values; remove its principal's program grants;
  and refresh the programs of the packages it lent programs to.
- **R10.** `set_package_state(T)` MUST keep one value per type for the package whose code
  runs, dropped when it is disabled; outside a package's code a hook or service registration
  MUST be refused.

### 4.3 Settings

- **R11.** A value MUST be checked against its `SettingSpec` as `check` does: nil is taken by
  every kind; otherwise `SettingKind::check_value`: `Bool` takes booleans, the strings `on t
  true yes` / `off nil false no`, and 0 or 1; `Int` takes integers and strings that parse as
  integers (trimmed); `Number` takes integers, integer strings (as integers) and finite
  decimal strings (kept as the trimmed string); `Str` and `Path` take strings; `Program` takes
  a non-blank string, trimmed; `Choice` takes a listed string (trimmed) and `#t`/`#f` as
  `"t"`/`"nil"` when listed; `Size` takes an integer ≥ 1 (rows), the same as a string, or
  `"P%"` with 1 ≤ P ≤ 100; `ListOf` takes a list whose every item checks; `Or` the first kind
  that takes it; `Cons(A, B)` a non-empty list whose first item checks as A and whose rest
  checks as B (a list), or, when B does not take the list, whose single remaining item checks
  as B; `Any` anything. A refusal MUST read `NAME takes KIND-PHRASE, not VALUE` with VALUE as
  Lisp writes it (`#t`, `"s"`, `(1 2)`).
- **R12.** Settings MUST be kept by (package, key) whether or not the package is registered:
  a value for a package not registered (or a Lisp package whose setting is not defined) MUST
  be stored unchecked and checked when the package is enabled (R7). For a registered native
  package, a key not in its manifest MUST fail with kind `bad-input`, `NAME has no setting
  KEY; it has: K1, K2`; a value that does not check MUST fail with `bad-input`, `NAME: ` and
  R11's message. A value set while enabled MUST reach `on_set`; if `on_set` fails, the old
  value (or no value) MUST be put back and the error returned. Nil puts the default back.
- **R13.** `package_set("", NAME)` MUST split NAME as `split_setting_name` does: a core
  setting of that exact name is the core's; otherwise the longest package name P (native,
  Lisp or declared with use-package) with NAME = `P-KEY`, KEY non-empty, preferring a native
  package whose manifest has KEY; none is the core's (or a Lisp-defined setting's). A
  setting the Lisp defined for a package is set through the core's settings.
- **R14.** A value for a setting of a native package whose kind names programs (`Program`,
  or one inside `ListOf`, `Or` or `Cons`) MUST be refused with kind `not-granted` unless its
  origin is the owner's (an init file, an owner's command, the session): `NAME names a
  program edom runs, which only the owner sets (in an init file, or with M-x
  customize-set-variable): not ORIGIN`. `Ed::set_setting` MUST refuse any such setting from a
  native package's code. Every setting of the package `remote-control` MUST be refused with
  `not-granted` unless the origin is the owner's.
- **R15.** A native package's principal `Principal::Core(NAME)` MUST be allowed exactly: its
  manifest's `programs` (by file name) and `program_paths` (by absolute path), plus, for
  every enabled package's setting naming programs that is its own or names it in
  `programs_for`, the programs the setting's value names if the owner set it, else its
  default's. A disabled package MUST be allowed nothing. Changing such a setting MUST
  recompute the allowance of the package and of each package in `programs_for`.

### 4.4 The facade

- **R16.** A package crate (`packages/*/` other than `api` and `builtin`) MUST NOT depend on
  `edom-core` or name `edom_core` or `edom_api::host` in `src/`; it MAY depend on `edom-api`,
  `edom-protocol` and other package crates, and on no other workspace crate. Its `src/` MUST
  NOT contain `allow(private_interfaces)`, MUST NOT use `std::process`, and MUST name no
  `Principal::Core` but its own name. The facade MUST re-export no core item whose public
  interface takes or lends `Editor`, and its own public functions MUST name `Editor` only in
  `host`. Every event and service of the core MUST have its package-side function in the
  facade.
- **R17.** `list-packages` MUST show the header `Packages (package-enable, package-disable,
  package-set)`, a blank line, then for each package in name order the line
  `format!("{:<10} {:<8} {:<7} {summary}  [{state}]")` of name, version and kind, state being
  `enabled`, `disabled: ERROR` or `disabled`; then indented lines `KEY = VALUE` for each
  setting (its value or default), `needs: ...`, `runs: ...` (manifest programs and program
  paths), and for a store package `source: SRC[ at PIN = COMMIT12 | at COMMIT12 | (a local
  directory)]`, `content: sha256:HEX12`, `trust: ...`, `state: ...`, `grants: ...`, `loads on:
  ...`, `after: ...`, `needs packages: ...`, `needed by: ...` (each only when non-empty), or
  `from: SOURCE` for another Lisp package.
- **R18.** The `packages` query MUST answer one list per package, `(name kind version enabled
  ((key value) ...))`, in name order.

### 4.5 Lisp and Elisp packages in the registry

- **R19.** `define-package` in the control Lisp MUST be evaluated in the file loaded as a
  package (the runtime's current package is that file, or for a store package any file of its
  directory); in a file another package's file requires it MUST raise `define-package: FILE:
  define-package belongs in the file loaded as the package (LOADED), not in a file it
  requires`; with no loaded package and no file, `NAME: not in a file loaded as a package`.
- **R20.** The core MUST refuse a `define-package` whose name is empty or holds whitespace or
  a control character (`bad-input`, `define-package: "NAME" is not a package name (no
  spaces)`), whose name is a native package's (`package`, `define-package: NAME is a native
  package of edom`), or whose name another source declared (`package`, `define-package: NAME
  is defined already, by SOURCE`). Declaring again from the same source MUST replace the
  manifest.
- **R21.** When the declaring source is a store package's declared name and differs from the
  name given, the package MUST be registered under the declared name; its version, summary
  and dependencies are the ones given.
- **R22.** A Lisp package MUST be registered enabled unless the owner disabled it by name or
  one of its `depends` is not an enabled package; with missing dependencies its error is
  `needs D1, D2` and, unless the owner disabled it, the echo area says `package NAME: ` and
  R6's message.
- **R23.** A disabled Lisp package's commands (those whose principal is its source, defined
  before or after the declaration), the keys bound to them (with their labels) and its
  settings MUST be kept aside: absent from the command table and keymaps, nothing sent to the
  runtime. Enabling MUST put them back, except a key now bound to something else, which stays.
  `package-enable` of a Lisp package with missing dependencies MUST fail as in R6.
- **R24.** Disabling a Lisp package that enabled packages depend on MUST be refused as in R8.
- **R25.** `reload-init` MUST forget every Lisp package; the new runtime declares them again,
  and one the owner disabled stays disabled.
- **R26.** An Elisp library loaded guarded MUST be declared with kind `elisp`, its name the
  file's stem if the load provided a feature of that name, else the first feature it
  provided, else the stem; its version and description from the library header; its depends
  those `Package-Requires:` names already declared as Elisp packages in this runtime, other
  than itself.

### 4.6 use-package: the form

- **R27.** `use-package` MUST take an identifier first; otherwise it is a syntax error
  `takes the package's name first: (use-package NAME #:KEYWORD ...)`. It MUST take exactly
  these keywords, each at most once: `#:source #:load-path #:pin #:main #:grants #:commands
  #:modes #:mode #:hook #:bind #:bind* #:bind-keymap #:bind-keymap* #:after #:custom #:init
  #:config #:disabled #:demand #:defer`. Another keyword MUST be a syntax error `#:K is not
  one of use-package's keywords: ` followed by that list; a symbol `:k` MUST be a syntax
  error `use-package's keywords are written #:k, not :k`.
- **R28.** Argument forms (any other shape is a syntax error naming the keyword's form):
  - `#:source`, `#:load-path`, `#:pin`, `#:main`: expressions evaluating to strings;
  - `#:grants (G ...)`: G an identifier (`network`, `processes`, `files`; also `net`,
    `process`, `file`) or `(KIND "TARGET")`;
  - `#:commands (ID ...)`, `#:modes (ID ...)`: identifiers;
  - `#:mode`: `"REGEXP"` (the mode is the package's name), `("REGEXP" . MODE)`, or a list of
    them; each MODE joins `#:modes` (not for a built-in declaration: R82);
  - `#:hook`: `HOOK`, `(HOOK . FN)`, `((H1 H2 ...) . FN)`, or a list of them. A hook name not
    ending in `-hook` or `-functions` gets `-hook`; a bare HOOK runs NAME-mode (NAME if it
    ends in `-mode`). Each is sent as the pair `(HOOK FN)`;
  - `#:bind`, `#:bind*`: `("KEY" . CMD)`, or a list of entries and the markers `:map LAYER`,
    `:prefix-map MAP`, `:prefix "KEY"`, `:menu-name "NAME"`. KEY may be `[remap CMD]`, sent as
    `<remap> <CMD>`. Entries bind in `global` (`#:bind`) or `override-global-map`
    (`#:bind*`) until a `:map`, then in that layer; a `:prefix-map MAP` with its `:prefix`
    makes the entry `(LAYER KEY MAP "prefix-map" MENU-NAME-or-"")` and the entries after it
    bind in MAP until the next `:map` or `:prefix-map`. `:prefix-map` without `:prefix`,
    `:prefix`/`:menu-name` before a `:prefix-map`, and any other `:keyword` (`:filter`,
    `:repeat-map`) are syntax errors;
  - `#:bind-keymap`, `#:bind-keymap*`: `("KEY" . KEYMAP)` or a list of them, sent as
    `(LAYER KEY KEYMAP "keymap")`;
  - `#:after`: a name, a list of names (all), `(:all X ...)` or `(:any X ...)`, nested;
  - `#:custom (ID VALUE ["comment"]) ...+`: one paren level deep;
  - `#:init E ...+`, `#:config E ...+`; `#:disabled`, `#:demand`, `#:defer`: expressions.
- **R29.** The form MUST run, in order: send `use-package-declare` (R31); one `setopt` of each
  `#:custom` ID, named as written, recorded at the form's `FILE:LINE` (sent as `package-set ""
  ID VALUE FILE:LINE`), whether or not `#:disabled` is true; then, unless `#:disabled` is true:
  each `#:mode` pair added to `auto-mode-alist`, the `#:init` forms, and `#:config` (R30).
- **R30.** `#:config` of a built-in declaration MUST run at once. Of a store declaration it
  MUST be kept and run, as the file that declared it, once, after the runtime has loaded the
  package and before it answers `package-loaded`. An error in it MUST be said (`use-package
  NAME: #:config failed: MESSAGE`) and MUST NOT undo the load. A new runtime starts with no
  kept `#:config`.
- **R31.** `use-package-declare`'s arguments are, positionally: NAME, SOURCE, PIN, MAIN
  (strings, `""` for none), GRANTS, COMMANDS, MODES, HOOKS (lists), DISABLED (`#t`/`#f`),
  FILE:LINE, LOAD-PATH (string), AFTER, BINDS, LOAD (`"demand"`, `"defer"` or `""`; `#:demand`
  true wins over `#:defer`). A HOOKS entry is a hook name (it loads the package) or `(HOOK
  FN)`. GRANTS are sorted and deduplicated. A `(file "T")` grant MUST be `~/`-expanded and
  absolute, a `(net "T")` target lowercased; a target with a tab or line break is refused.

### 4.7 use-package: declarations in the core

- **R32.** A declaration sent while init is not done MUST be recorded, its stubs and keys
  made at once, and fetching deferred until init is done (R40); one sent later MUST act at
  once.
- **R33.** A built-in declaration MUST be refused (`bad-input`, `use-package NAME: FLAG is for
  a package fetched from a #:source or read from a #:load-path`) if it gives `#:pin`,
  `#:main`, `#:grants`, a command, a mode, or a hook without a function, or `#:after`. Its
  hooks MUST be hooks Lisp hears or names ending in `-mode-hook`, and its keys parse (R38).
- **R34.** A built-in declaration with DISABLED true MUST disable the package (as R8; an error
  becomes `use-package-error` `use-package NAME: MESSAGE`) and mark it disabled by
  declaration. Otherwise it MUST enable the package when a declaration had disabled it (this
  init, or the previous one after init done), or when it is a native package not enabled (a
  package off by default, or disabled with `package-disable`), marking it enabled by
  declaration; then bind its keys. Once init is done, a built-in declaration naming no native
  or Lisp package and not disabled MUST say `use-package NAME: edom has no package NAME, and
  no #:source says where to fetch it` (not an error).
- **R35.** A store declaration MUST be refused, with kind `bad-input` and `use-package NAME: `
  prefix, when: both `#:source` and `#:load-path` are given; `#:pin` is given with
  `#:load-path`; NAME is not a store name (R50) (`a fetched package's name is letters, digits,
  -, _ and + (no dots)`); NAME is a native package (`NAME is built into edom: drop #:source to
  configure it`); `#:pin` is not a valid pin (R51); `#:main` is absolute, empty in a part, or
  has a `..` part; `#:source` does not parse (R52); `#:load-path` is not absolute after `~/`
  expansion; a trigger command is a command of edom's or of another package (not this
  package's stub or command); a hook is unknown (R33's rule); `#:after` names NAME itself; a
  key does not parse (R38). It MUST be refused with `use-package-error` when a Lisp package
  NAME is loaded already from another source.
- **R36.** An accepted store declaration MUST: set the grant kinds NAME may hold to exactly
  the kinds of its GRANTS (R70); if DISABLED, add NAME to the owner's disabled list; register
  NAME as a Lisp package (R20) of kind `elisp` iff `#:main` ends in `.el` (else `lisp`),
  version PIN or `-`, summary `from SRC` or `from the directory SRC`, no depends, source NAME;
  define a stub for each trigger command not yet defined for real (R37); bind each key whose
  layer exists now and keep the others for when it loads. A declaration again with the same
  source URL, pin and directory MUST keep its phase (a `Failed` or `Deleted` phase becomes
  `Waiting`); with another, the phase becomes `Waiting`. Calls and events waiting, and the
  load state, are kept.
- **R37.** A trigger is each of `#:commands`, `#:modes`, every `#:bind` command (not keymaps
  or prefix maps) and every `#:hook` function, once each. A stub MUST be a native command of
  effect `external` with principal NAME and the doc `CMD is in the package NAME, which is not
  loaded yet: running it loads the package (fetching and asking for trust first if need be),
  then runs CMD.` A stub of a disabled package is kept aside as R23. A command the package's
  code defines for real replaces its stub.
- **R38.** Every key of a declaration MUST parse as a key or a remap; a remap MUST bind a
  command, not a keymap (`bad-input`, `KEY remaps a command, so it binds to a command, not to
  a keymap`). The first declaration that names `override-global-map` MUST create that layer
  with precedence 150, enabled everywhere. A `#:bind` key binds as an init file's
  `keymap-set` would (so `reload-init` takes it back); a prefix map's layer is created with
  global precedence, enabled nowhere, if it does not exist.
- **R39.** A declaration is **lazy** iff not `#:demand`, and either `#:defer`, or it has a
  command, mode, hook, hook pair or key.

### 4.8 use-package: fetching

- **R40.** A store package MUST be fetched only when init is done, a store is set, it is not
  disabled, not `Fetching` and not `Deleted`. A `Ready` package with a checkout checked this
  run MUST go straight to activation (R66). Setting the store after init is done MUST start
  every declared package's fetch. Without a store, nothing is fetched, and `list-packages`
  says `not fetched (this run has no package directory)`.
- **R41.** The commit a fetch MUST produce: for an ordinary fetch or `package-install`, the
  lock's commit when the lock records the same source URL and the same pin, else the pin
  resolved anew; for `package-update`, the pin resolved anew after fetching the source; for
  `package-rollback`, the lock's previous commit (none: the echo area says `package NAME has
  no version to roll back to` and nothing is fetched). `package-install` MUST first remove the
  checkout of the lock's commit.
- **R42.** git MUST be run through the process choke point as `Principal::Core("package-
  manager")`, whose only program is `git`, with `-c core.hooksPath=/dev/null -c
  protocol.ext.allow=never`, the environment `GIT_TERMINAL_PROMPT=0`, `GIT_ASKPASS=`,
  `SSH_ASKPASS=`, `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`, and every other
  `GIT_*` variable of edom's environment plus `GIT_DIR`, `GIT_WORK_TREE` and
  `XDG_CONFIG_HOME` unset. For a source a package's manifest named (not the owner's, not a
  recipe), git MUST also get `-c protocol.ssh.allow=never -c protocol.git.allow=never` and
  `GIT_SSH_COMMAND=false`.
- **R43.** Each run of git MUST be killed once it has run longer than `package-fetch-timeout`
  seconds, failing with `git STEP took longer than N s and was stopped (package-fetch-
  timeout)`; a cancelled fetch (`C-g` right after the command that started it, or
  `progress-cancel`) MUST kill git and fail with `git STEP was cancelled`. A git exit other
  than 0 MUST fail with `git STEP failed: STDERR` (its leading `fatal: ` dropped; `no reason
  given` when empty). STEP is `clone`, `fetch`, `rev-parse`, `cat-file`, `remote` or
  `checkout`.
- **R44.** A fetch MUST: remove `NAME/git` when its `origin` is not the source URL; clone
  (`clone --bare --quiet --no-recurse-submodules -- URL NAME/git.tmp`, renamed to `NAME/git`
  when whole) if absent; for an exact commit, fetch the source (unless just cloned) when the
  commit is absent, and fail `commit C12 is not in SRC any more` if still absent; otherwise
  fetch (unless just cloned and not an update) with `--prune --force --no-recurse-submodules
  origin +refs/heads/*:refs/heads/* +refs/tags/*:refs/tags/*` and resolve `PIN^{commit}` (or
  `HEAD^{commit}`), failing `#:pin "P" is not a tag, branch or commit of SRC` or `SRC has no
  default branch`, and `git named "X" as the commit` if the answer is not 40 lowercase hex
  digits; then, if `NAME/COMMIT` is absent, check out COMMIT into `NAME/COMMIT.tmp` with an
  index file `NAME/index.tmp` and symbolic links kept as links, rename it to `NAME/COMMIT`,
  and make every file in it read-only.
- **R45.** A failed fetch MUST leave the store as it was: a clone or checkout exists only
  under its final name when whole, and a `.tmp` left by a failure is removed by the next
  attempt.
- **R46.** After the checkout the content (R53) MUST be computed; for an exact commit whose
  lock content differs, the fetch MUST fail with `its content at C12 is H12, not L12 as
  packages.lock records: it was not used (package-update fetches it anew, to trust again)`.
- **R47.** Each step MUST be told as it starts (`cloning SRC`, `fetching SRC`, `checking out
  C12`, `reading DIR`): the echo area says `Package NAME: STEP...` when the step changes,
  `list-packages` says `fetching: STEP`, and the mode line shows a progress reporter
  `Package NAME: fetching`.
- **R48.** On success (not a `#:load-path`) the lock MUST record NAME's source URL, pin,
  commit and content, with the previous (commit, content) set to the old lock's when an
  update or rollback changed the commit, kept when the commit is unchanged, and none
  otherwise; the lock file MUST be rewritten whole; every checkout of NAME but the current and
  previous commits MUST be removed. The echo area says `Package NAME is up to date (C12)`,
  `Package NAME: OLD12 -> NEW12` (with ` (reload-init runs it)` when it was loaded), or
  `Package NAME fetched at C12`.
- **R49.** A failed update or rollback of a package that has a checkout MUST leave it `Ready`
  at what it had, recording the failure (`list-packages`: `loaded; the last update failed:
  WHY`) and saying `use-package NAME: package-update failed: WHY; it stays at C12` (or
  `package-rollback`, or `as it was` for a directory). Any other failure MUST make it
  `Failed(WHY)`, drop its waiting calls, set its registry error to WHY, and say `use-package
  NAME: WHY`.
- **R50.** A store package's name MUST be 1 to 100 bytes, an ASCII letter or digit first,
  then ASCII letters, digits, `-`, `_`, `+`.
- **R51.** A pin MUST be non-empty, not start with `-`, not contain `..`, and hold only ASCII
  letters, digits, `-`, `_`, `.`, `/`, `+`. A whole commit is 40 lowercase hex digits.
- **R52.** A source MUST be read as: trimmed; refused when empty, starting with `-`, or
  holding whitespace or a control character; `github:O/R`, `gitlab:O/R`, `codeberg:O/R` as
  `https://github.com/O/R.git` (resp. gitlab.com, codeberg.org; a `.git` suffix of R is not
  doubled) and `sourcehut:O/R` as `https://git.sr.ht/O/R`, O and R non-empty, not `.` or
  `..`, of ASCII letters, digits, `-_.~`, exactly two parts; then refused when containing
  `::` (a remote helper) or starting `http://` or `git://`; `https://`, `ssh://` and
  `file:///` URLs as written; `~/P` as HOME/P and any absolute path as written; `USER@HOST:P`
  (no `/` before the colon, P non-empty) as written; anything else refused.
- **R53.** A `#:load-path` package MUST be read without git and without the lock, as a
  directory (`#:load-path DIR is not a directory` otherwise), its content computed at every
  fetch (every start, `package-update`, `package-install`), with the commit `local`. A
  directory in it marked as a cache (a `CACHEDIR.TAG` with the standard signature, as
  cargo's `target`) is not of the package: its files MUST count neither for the size nor
  for the content, and none of them is loaded. It has
  no versions (`package-rollback` fails, R76).

### 4.9 use-package: content and trust

- **R54.** A package's content MUST be computed over every regular file below its directory,
  excluding a top-level `.git`, and MUST be refused if any entry is a symbolic link (`P is a
  symbolic link: a package may not hold links`), neither a file nor a directory, has a name
  that is not UTF-8 or a relative path with a tab, CR or LF, or if it holds more than 10,000
  files or more than 64 MiB (corrected 2026-11-21 from "10,000 or more", to agree with R91,
  the message and the code) (`it holds more than 10000 files or 64 MB`).
- **R55.** The content hash MUST be `sha256:` followed by the lowercase hex SHA-256 of the
  listing (section 5).
- **R56.** No code of a store package MUST be loaded unless the grant `(NAME, code, HASH)` for
  its current content hash is held (saved or for the session). Trust MUST be asked only when
  no minibuffer is open and no keys are pending, in a prompt only a typed key answers
  (owner-only, requiring a match among `no`, `yes`, `session`), and only once the grants file
  has been read.
- **R57.** One question MUST cover the package and every package in its dependency order not
  trusted yet, the package first: `Trust package LINE?` or `Trust package LINE, and the
  packages it needs: LINE; LINE?`, followed by ` A change to its files asks again.` for a
  `#:load-path`, where LINE is `NAME from SRC[ at PIN = C12| at C12] (sha256:H12), which asks
  to: WANT; WANT` (`from the directory SRC` and no `at` for a directory; ` at PIN = C12` only
  when PIN does not start with C12), WANT being each grant described (`run git`, `reach H on
  the network`, `read and write files in D`, `ask to run programs`, `ask to reach the
  network`, `ask to use files`) or `nothing beyond its own directory`.
- **R58.** `yes` MUST save the code grant of each listed (name, hash), dependencies first, and
  each listed package's exact grants, in the grants file; `session` the same until edom quits;
  each says `Trusted package A, B (revoke-grant takes it back)` or `Trusted package A, B until
  edom quits`. Any other answer, or leaving the prompt, MUST be a no for those (name, hash)
  until edom quits: their waiting calls and events dropped, saying `Package NAME does not
  run; package-trust asks again`.
- **R59.** Running a trigger of a package whose trust is missing MUST ask again even after a
  no this session, saying `Package NAME is not trusted yet: answer the question to run CMD`.
  Content trusted before (a rollback) MUST load without a question.

### 4.10 use-package: dependencies

- **R60.** A store package's manifest MUST be read from its main file as text, without
  running it: for a `.el` file, the first 8000 characters' `;; Version:` or `;;
  Package-Version:` (first wins, first word) and `;; Package-Requires: (...)` (case-
  insensitive key; entries `(NAME "V" ...)`, `(NAME)` or `NAME`; `emacs` left out); for any
  other file, the first top-level `(define-package NAME #:KEY VALUE ...)` outside comments
  (`;`, `#| |#`, `#;`) and strings, its `#:version "V"` and `#:depends (DEP ...)` (section 3.4's DEP
  shape), other `#:KEY VALUE` pairs ignored. A file with no such form has an empty manifest; a
  malformed form or unbalanced file is an error (`MAIN: WHY`) that blocks the load (`its
  manifest: WHY`).
- **R61.** The main file MUST be `#:main` if given (`#:main "M" is not a file of the package`
  otherwise), else the first of `NAME.rkt`, `main.rkt`, `NAME.el` present (`it has no NAME.rkt,
  main.rkt or NAME.el: name its file with #:main` otherwise, which fails the load).
- **R62.** For each dependency D of NAME's manifest, once NAME is fetched: D = NAME is
  skipped; a declared D gains NAME as a dependent; a native or Lisp package D needs nothing
  fetched; otherwise, for an Elisp NAME, a D elisp-lite has built in
  (`lisp/elisp-lite/builtin-features.txt`) is skipped and a D in `package-recipes` takes that
  source and (unless given) pin; a D with a source is then declared as a dependency of NAME
  (no keywords but source and pin); one with none is left (R64 decides).
- **R63.** At most 32 dependencies MUST be taken from one manifest (more blocks NAME: `its
  manifest names N dependencies; at most 32 are fetched`), and a source the manifest names
  (not a recipe's) MUST NOT be fetched more than 8 packages away from an owner-declared one
  (`its dependency D is more than 8 packages deep`). A source the manifest of a package not
  yet trusted names MUST NOT be fetched until the owner answers `yes` to `Package NAME (not
  trusted yet) names packages to fetch: D from S; .... Fetch them, to be asked whether to
  trust them all? ` (owner-only, typed key, `no`/`yes`); `no` blocks NAME (`the owner would not
  fetch what its manifest names`) for that content. Dependencies so fetched are fetched as R42's
  untrusted sources.
- **R64.** Before loading, the dependency order MUST be computed depth-first, dependencies
  before dependents, NAME last, and the load MUST be blocked, saying `use-package NAME: WHY`
  once per new reason, when: a cycle (`packages A -> B -> A need each other: a cycle, so none
  of them is loaded`); a dependency blocked, failed, deleted, disabled or failed to load (`its
  dependency D ...`); a dependency that is native or Lisp with a version older than asked (`it
  needs D V or later, and edom has W`); a declared dependency whose manifest version (or `0`)
  is older than asked (`N needs D V or later; D at C12 is W`); a non-Elisp package needing a
  D that is neither declared nor edom's (`it needs D, which no use-package declares and its
  #:depends gives no #:source for`). An Elisp package's undeclared, unrecipe'd, non-built-in
  dependency does not block; elisp-lite's loader reports it. Versions compare as Emacs's
  `version-to-list`: a leading `v`/`V` dropped, parts split on `.`, each the number its
  leading digits make (0 if none), shorter padded with zeros.
- **R65.** A package only a dependency's dependent declared MUST be asked about and loaded
  only with what needs it.

### 4.11 use-package: loading and laziness

- **R66.** A fetched, unblocked package whose dependency order is all here MUST: ask for trust
  if any package in the order is untrusted (also when it is lazy, so its first use can run);
  otherwise load the order if it is **eager**: not lazy and its `#:after` (if any) is done, or
  a trigger has fired. `#:after`'s `X` is done when X is a store package the runtime has
  loaded and that is enabled, or any other package that is enabled; `(:all ...)` all, `(:any
  ...)` any.
- **R67.** Packages of an order MUST load one at a time: the first not loaded is requested;
  the next waits for its `package-loaded`. A load MUST be requested only when init is done and
  the package is enabled; the request carries NAME, the checkout directory, the main file,
  every listed (path, digest), and the saved `net` and `file` grants of NAME of kinds it
  declared. A runtime that is gone or older than protocol 12 MUST answer at once as a
  failure: `the Lisp runtime does not load packages (protocol 12)`.
- **R68.** The runtime MUST refuse the load if a regular file below the directory (outside
  `.git`) is not listed or a listed file is missing or has other digests; it MUST read every
  module of the directory from its source, never `compiled/`, hashing the bytes it evaluates
  against the listed digest (`P is not a file of the package the owner trusted; it is not
  loaded`, `P changed after the owner trusted it; it is not loaded (package-install fetches
  it again)`); for a `.el` main file every file elisp-lite reads from the directory is checked
  the same way. The package is guarded as NAME with its directory and the grants sent
  ([`runtime.md`](../lisp/runtime.md)).
- **R69.** On `package-loaded` ok: keys kept for layers it brings MUST be bound (a layer still
  absent says `use-package NAME: #:bind KEY: package NAME has loaded but made no layer L`);
  keys waiting for a keymap it brings MUST be read in it; each waiting call MUST run as `M-x`
  would (in its buffer for a hook's call or a file's, spec/engine/syntax.md R58; dropped
  without a word when that buffer was killed meanwhile) unless its command is still a stub (`package NAME
  has loaded but does not define CMD: check its #:commands`) or the owner ran another command
  since (`NAME loaded; run CMD again`); each waiting event MUST be sent to the package's
  handlers of it; then every declared package is reconsidered. On failure: Load `Failed`,
  registry error `failed to load: WHY`, `package NAME failed to load: WHY`, waiting keys
  dropped.
- **R70.** A store package MUST hold only grants of the kinds its declaration lists: a request
  for another kind is refused without a question, whatever was granted before; its exact
  grants are given with the trust (R58).
- **R71.** Running a stub MUST record the call (one per command, the last kept) and: if
  fetching, say `Fetching package NAME for CMD...`; if failed, fail `CMD: package NAME: WHY`;
  if waiting or deleted, fail `CMD: package NAME is not fetched, and this run has no package
  directory` without a store, else start the fetch; if loaded, fail `package NAME has loaded
  but does not define CMD: check its #:commands`; if its load failed, fail `CMD: package NAME
  failed to load: WHY`; if loading, say `Loading package NAME for CMD...`; if blocked, fail
  `CMD: package NAME: WHY`; if untrusted, R59; else load. Failures have kind
  `use-package-error` and drop the waiting calls.
- **R72.** A key bound with `#:bind-keymap` to a keymap that does not exist yet MUST load its
  package as running a trigger does; the keys typed wait and are read in the keymap once it
  has loaded; `C-g` stops the wait; if trust is asked first, the keys are typed again after.
  A package that loaded without that keymap says `package NAME has loaded but made no keymap
  L`.
- **R73.** When a hook runs: for each enabled built-in declaration with pairs for it, each FN
  MUST run (in the hook's buffer, with prefix argument 1 when FN ends in `-mode`); for each
  enabled, not disabled store declaration with pairs for it or a bare hook for it while not
  loaded: if loaded, its FNs run now; else it becomes wanted, up to 16 calls and (for a bare
  hook) up to 16 events are kept, and it is activated.

### 4.12 use-package: maintenance

- **R74.** `package-install NAME` MUST fail with `use-package-error` `NAME is not a package
  use-package fetches (declare it with #:source)` for a name not declared, `This run has no
  package directory` without a store; do nothing while fetching; else forget the checked
  checkout, fetch as R41 (checkout made anew), and say `Fetching package NAME...`.
- **R75.** `package-update NAME` MUST fail as R74; do nothing while fetching; else fetch with
  the pin resolved anew and say `Updating package NAME...`. New content needs trust again.
- **R76.** `package-rollback NAME` MUST fail as R74 for an undeclared name, with
  `use-package-error` `package NAME is a #:load-path directory, used as it is: it has no
  versions`, or `package NAME has no version to roll back to` when the lock has no previous
  commit; else fetch the previous commit exactly.
- **R77.** `package-delete NAME` MUST fail with `NAME is not a package use-package fetched`
  unless declared or locked; refuse while enabled packages need it (R8); else disable it,
  remove its commands and their keys, its stubs, settings, registry entry, Lisp hooks, the
  owner's disabled mark, its checked checkout, its lock line (rewriting the lock), its store
  directory, its saved grants and its declined questions, set phase `Deleted`, and say
  `Package NAME deleted; the init still declares it, so package-install or reload-init fetches
  it again` (or `Package NAME deleted`). Its code stays in the runtime until `reload-init`.
- **R78.** `package-autoremove` MUST fail with `The init files have not loaded yet` before
  init is done; else delete (R77's removal) every package named in the lock or as a store
  directory (a valid name) that is not owner-declared and not reached through the manifests of
  kept packages (their checked checkout, else the lock's commit's main file), returning the
  names.
- **R79.** `package-trust NAME` MUST fail as R74 for an undeclared name, with `package NAME
  is not fetched yet` without content; say `Package NAME is trusted already` when trusted;
  else forget the no for its current content, mark an eager package wanted, and queue the
  question.

### 4.13 reload-init

- **R80.** `reload-init` MUST, before the new init runs: forget every declaration (built-in and
  store), stub, waiting load, waiting call and queued question; clear each declared name's grant
  kinds; remember which packages declarations had disabled or enabled and which stubs existed.
  Checked checkouts, the lock and trust stay.
- **R81.** When the new init is done: stubs of the old init not declared again MUST be removed;
  a package an old declaration disabled and no new one does MUST be enabled again; a package an
  old declaration enabled and no new one names MUST be disabled again; each store package
  declared MUST be fetched again as R40 (an exact commit already in the store needs no
  network) and activated.

### 4.14 Settled cases

- **R82.** A built-in declaration's `#:mode` (no `#:source`, no `#:load-path`) MUST only add
  its pairs to `auto-mode-alist` (R29): its MODEs MUST NOT join MODES, so the core's refusal
  of modes for a built-in declaration (R33) does not apply to it. `(use-package dired #:mode
  ("\\.x\\'" . dired-mode))` is accepted.
- **R83.** `#:defer` with any true value, a number included, MUST be sent as LOAD `"defer"`
  (R31): `#:defer N` is not a delay.
- **R84.** A store package declared without `#:main` MUST be registered with kind `lisp`
  (R36) and, once its files are fetched or read, kind `elisp` iff the main file found (R61's
  `NAME.rkt`, `main.rkt`, `NAME.el`) is `NAME.el`.
- **R85.** `package-update-all` MUST stop at the first `package-update` that fails, as Emacs's
  `package-upgrade-all` does (the only failure it meets is `This run has no package
  directory`, the same for every package).
- **R86.** The control Lisp's `use-package` MUST NOT send a bare hook in HOOKS (R28 pairs
  each with its function); R73's bare hook is `use-package-declare`'s, for a caller that
  sends it directly.
- **R87.** (Revised 2026-11-30, decision 0187: a native manifest's powers are enforced,
  spec/packages/model.md R21; the text below is what it said before.) `Manifest::hosts` and `Manifest::paths` were for a reader of the manifest only:
  `list-packages` does not show them and no check reads them (the network and file checks
  go by the owner's grants).

### 4.15 State machines, bounds and planted input (2026-11-21)

- **R88.** A store package's **phase** MUST change only so: `Waiting -> Fetching` when R40
  allows; `Fetching -> Ready` on success (R48); `Fetching -> Failed(WHY)` on failure, or back
  to `Ready` for a failed update or rollback of a package with a checkout (R49);
  `Ready -> Fetching` on `package-install`, `package-update`, `package-rollback` (R74 to R76);
  `Failed | Deleted -> Waiting` when it is declared again (R36) and `Deleted -> Waiting` on
  `package-install`; any phase `-> Deleted` on `package-delete` (R77). Its **load** MUST change
  only so: `No -> Loading` when the load is requested (R67); `Loading -> Loaded` or
  `Loading -> Failed(WHY)` on its `package-loaded`; `-> No` on `package-delete` and when
  `reload-init` forgets the declarations (R80). Its **trust** is `untrusted -> asked -> trusted
  (saved | session) | declined`; `declined` lasts until edom quits or `package-trust` (R79);
  new content is `untrusted` again (R75).
- **R89.** A `package-loaded` MUST be applied only to a package whose load is `Loading`; one for
  a package that is not (deleted, disabled or declared again while its load was out) MUST be
  logged and ignored: it binds no key and runs no call.
- **R90.** While a store package is `Fetching`, a second fetch of it MUST NOT start
  (`package-install` and `package-update` do nothing, R74, R75); fetches of different packages
  MAY run at once, each on a worker thread; the editor thread only polls them (section 8).
- **R91.** A package's files MUST cost edom at most 64 MiB of memory while its content is
  computed (R54): a file MUST be refused from its size before it is read whole, and the count
  of 10,000 files checked before a file is read. What git writes MUST be bounded too: a
  checkout MUST be refused from the tree's listing (`git ls-tree -r -l`) before anything is
  written when the tree holds more than 10,000 entries or 64 MiB of blobs
  (`it holds more than 10000 files or 64 MB at COMMIT12`); a clone or fetch MUST be stopped
  once the package's bare clone holds more than 256 MiB (`git clone|fetch wrote more than
  256 MB and was stopped`), measured every 250 ms; and one run of git MUST be stopped once it
  has printed more than 16 MiB (`git STEP printed more than 16 MB and was stopped`). Each is
  a failed fetch (R49) besides `package-fetch-timeout` (R43).
- **R92.** Whatever `packages.lock` holds, no code MUST load unless the content hash computed
  from the checkout on disk is trusted (R56) and the runtime's digests of every file match it
  (R68): a planted or corrupt lock line can make a fetch fail (R44, R46) or pick a commit,
  never run untrusted bytes. A lock line MUST be used only when its source and pin equal the
  declaration's (R41); a line with a name that is not a store name (R50) or a commit that is
  not 40 lowercase hex MUST be skipped, so nothing outside the store is named; two lines of
  one name: the later is taken.
- **R93.** A checkout directory already in the store (`NAME/COMMIT`) MUST NOT be trusted for
  being there: its content MUST be computed again before it is used in a run (a `Ready`
  package with "a checkout checked this run", R40), and its files MUST be the ones the runtime
  hashes as it reads them (R68), so a file changed or added after the check is refused.
- **R94.** A setting MUST have one origin whatever name it was set under: `PACKAGE-KEY` through
  the core, or (package, key), before or after the package defines it; `reload-init` MUST
  reset to its default only a setting whose origin is the old init files and which the new
  ones did not set (runtime.md R14). So a `#:custom` value set before the package loaded is
  the one its setting then has, and is not reset by the next `reload-init` that sets it again
  (regression: commit af0b6561, "a Lisp package's setting has one origin key").
- **R95.** A stub MUST exist exactly while its declaration does and no command of that name is
  defined for real (R37): when the package's own command replaces the stub, forgetting the
  runtime (`reload-init`, `restart_lisp`) MUST NOT bring the stub back as a native command
  (runtime.md R81); after `reload-init`, a stub exists iff the new init declares its trigger
  (R81; regression: commit af0b6561).
- **R96.** A source a manifest names that is a local path, `~/`, or a `file:///` URL MUST be
  named as written in R63's question and fetched only after its `yes`, as any other; with no
  `yes` the store MUST NOT copy it (SEC-0095: a manifest naming `~/.password-store`).
- **R97.** What a repository named as a source cannot do before the owner trusts its exact
  content: run code in git (R42: hooks off; no submodules; no remote helpers; no prompts;
  the owner's git configuration, credential helpers and `GIT_*` ignored, so no filter or LFS
  driver runs); run code in edom (R56; the manifest is read as text, R60); be loaded from a
  link or from more than 10,000 files or 64 MiB (R54); fetch what it names over ssh or git's
  protocol, or at all without the owner's `yes` (R42, R63); name more than 32 dependencies or
  reach more than 8 levels (R63). After trust it is a guarded package (runtime.md R93, the index of the guard),
  held to the grant kinds its declaration lists (R70). The core enforces everything here but
  what runs after trust, which is the runtime's guard.
- **R98.** A native package's `enable`, `disable`, `on_set`, hooks and services MUST be run as
  that package (its record), on the editor thread, with no time bound (section 8): a native
  package is trusted code, and nothing here bounds it.

### 4.16 Second pass: threads, crash points, planted and crafted input (2026-11-21)

- **R99.** A package's manifest (R60) MUST be read on the fetch's worker thread, never on the
  editor thread, and reading it MUST be bounded whatever the main file holds: at most 1 MiB of
  a control Lisp main file is read (more is the error `MAIN: its manifest is past the first
  1 MiB`), lists nest at most 256 deep (`MAIN: lists nested more than 256 deep`), and nothing
  read is freed or compared by recursion. A main file built to exhaust memory or the stack
  (a million nested lists) is a blocked load (`its manifest: WHY`), never a stalled editor
  or a crash. The same holds for the manifests `package-autoremove` reads (R78).
- **R100.** A fetch worker that panics or ends without a result MUST count as a failed fetch
  (R49, `the fetch stopped: WHY`): its progress reporter is ended, the count of running
  fetches goes down, and the phase leaves `Fetching`. Nothing a lock line holds MUST make a
  worker panic: section 5's grammar is checked field by field when the lock is read (a
  `content` or `previous-content` that is not `sha256:` and 64 lowercase hex digits makes the
  line skipped), and text from the lock is never cut at a byte offset.
- **R101.** At most one worker MUST fetch a package name at any time, and a result MUST be
  applied only to the fetch that started it. Each fetch carries a generation; `reload-init`
  (R80), a declaration again with another source or directory (R36), and `package-delete`
  (R77) end the generation: the running fetch is cancelled (as `progress-cancel`, R43), the
  next fetch of that name waits until the old worker has returned, and the old result is
  discarded (logged to `*Messages*`), so that it neither sets a phase, nor writes a lock
  line, nor brings back a `Deleted` package. `Deleted` leaves only by R88's transitions.
- **R102.** R89 in detail: disabling a store package (`package-disable`, a declaration with
  `#:disabled`) while its load is `Loading` MUST set its load to `No`, so that the answer
  is ignored: no key is bound and no waiting call runs for a disabled package. A declaration
  again with the same source and directory keeps the load out and its answer applies (R36);
  one with another source ends it as R101 does. R89's "declared again" means the latter.
- **R103.** What a repository's manifest names MUST be checked before the owner is shown it:
  in R63's question and R57's LINE, each dependency's name MUST be a store name (R50) and
  each source MUST have been read by R52, or the dependency is not listed and NAME is
  blocked (`its dependency D: WHY`). R52 MUST also refuse a source holding a character of
  Unicode category Cf (format characters: U+202A to U+202E, U+2066 to U+2069, U+200B to
  U+200F, ...) or longer than 1,000 bytes, so that a question cannot be made to show a
  path other than the one fetched (R96: `~/.password-store` hidden behind a right-to-left
  override). A name or source in any question or message is written as it is checked, on
  one line.
- **R104.** Text git prints to standard error comes partly from the server (`remote:` lines).
  The WHY of R43's `git STEP failed: STDERR` MUST be cut to its first 500 characters, its
  line breaks shown as `; ` and every other character of category Cc or Cf shown as
  `\u{HEX}`, before it reaches the echo area, `*Messages*`, `list-packages` or a registry
  error.
- **R105.** A source URL MUST NOT carry a password or token: an `https://` or `ssh://` URL
  whose authority has userinfo with a `:` MUST be refused (`#:source holds a password: name
  it without one`), so that no secret is written to `packages.lock`, shown in a trust
  question, `list-packages` or `*Messages*`, or passed to git on its command line.
- **R106.** A store MUST be used by one edom at a time. A run MUST hold an exclusive `flock`
  on `STORE/packages.lock.lck` (taken when the store is set, held until exit) before it reads
  the lock; a run that cannot take it MUST run without a store (R40's `not fetched (this run
  has no package directory)`, with the reason in `*Messages*`). Two runs on one store would
  otherwise each rewrite the whole lock from their own memory, losing the other's lines, and
  remove each other's `git.tmp`, `COMMIT.tmp` and `index.tmp`. The shell's runs that take no
  instance lock ([`../shell/app.md`](../shell/app.md): `--session-file`, `--web-dir`) are the
  case this rule is for.
- **R107.** The lock file MUST be written as R48 says and made durable: the temporary file
  written and flushed to disk (`fsync`), renamed, and the store directory flushed. A lock lost
  or emptied by a crash anyway is an empty lock: its consequence is R41's pin resolved anew
  and new content trusted again (R56), never code run without trust. The store directory a
  run creates SHOULD be created with mode 0700, as the rest of edom's Application Support is.
- **R108.** git for the store MUST read no configuration but what R42 passes and what its own
  clone wrote: every run is also given `-c core.fsmonitor=false`, so that a `NAME/git/config`
  planted in the store cannot name a program the checkout (which has a work tree) runs. What
  a planted file of the store can do is then R92's and R93's: make a fetch fail, never run
  code.
- **R109.** Two store packages' directories MUST NOT nest: a `#:load-path` directory inside
  another store package's directory, holding one, or holding the store MUST be refused
  (`use-package NAME: #:load-path DIR is inside OTHER's directory`), since the runtime
  finds a file's package by the first directory that holds it
  ([`../lisp/runtime.md`](../lisp/runtime.md), `store-dir-of`).
- **R110.** The origin a package setting is recorded with (R14, R94) MUST be the principal's:
  a value set for a principal other than the owner (a guarded package, remote control) MUST
  be of origin `Package(P)` even while the init files load, so that `reload-init` does not
  treat a guarded package's value as the init's.
- **R111.** Who may run this part's commands. A guarded principal MUST be refused every
  command of section 3.1 but `package-set` of its own package
  ([`../security/principals.md`](../security/principals.md) R17). `use-package-declare` and
  `package-trust` MUST be the owner's alone (refused for remote control whatever its
  capabilities, as `trust-directory` is): a declaration names the sources and grant kinds
  that the owner's trust question then offers under the owner's own init's authority, so a
  declaration by anyone else is a way to ask the owner for grants in the owner's name. The
  other commands of section 3.1 MAY run for remote control with its `external` capability.

### 4.17 Third pass: names the file system folds, files other versions read (2026-11-22)

- **R112.** Two store package names that differ only in ASCII case MUST be one name: the
  store is on APFS, which by default finds `STORE/Dash` and `STORE/dash` as one directory.
  A declaration (the owner's, a manifest's dependency, a recipe's) of a name that folds to
  one already declared, fetched or in the lock under another spelling MUST be refused
  (`NAME and OTHER differ only in case; edom's store cannot hold both`) before anything is
  fetched, removed or written; the lock MUST NOT hold two such lines. Otherwise a
  dependency `Dash` from another source removes `dash`'s clone (R44's origin check), its
  checkouts (R48's prune) or, on `package-delete`, the whole directory, under a package
  that is loaded or loads lazily later. (Divergence D19.)
- **R113.** `packages.lock` MUST say its format's version in its header, and an edom MUST
  NOT rewrite a lock whose version is newer than it reads. It MUST then fetch none of the
  packages that lock names (fetching them as unlocked would move them to other commits
  silently), and say once `packages.lock was written by a newer edom; it is left as it is
  and its packages are not fetched`. A line with more fields
  than this version knows MUST be kept as written when the lock is rewritten. So that
  running an older edom after a newer one (a rollback of the app) neither drops the newer
  lock's pins nor moves packages to other commits. (Divergence D20.)

### 4.18 Fourth pass: a fetched package in the sandbox, its `#:config` in the owner's runtime (2026-11-22)

- **R114.** With the sandbox of guarded packages
  ([broker](../security/broker.md#R62)), a store package loads in the sandbox and its
  `#:config` runs in the owner's runtime (`run-config`, broker R63), so the config reaches
  the package only through the core (settings, keys, hooks, commands by name with
  `run-command`), never by calling its functions or reading its variables, which are in
  the other process. A `#:config` that names a function or variable the package defines
  and the owner's runtime does not MUST fail with a message that says so
  ("use-package NAME: #:config failed: F is NAME's, which runs in the sandbox; reach it with
  setopt, keymap-set or run-command"), said in the echo area and kept in *Messages* as R30
  says, not on stderr only; the reference's use-package page MUST say which forms of
  `#:config` work. An owner who writes `(use-package foo #:config (foo-setup))`, as Emacs's
  use-package has it, otherwise sees foo load with nothing set up and no reason given.
  (D21.)

### 4.19 Step 1 of the permission model: where a package runs (2026-11-25, SEC-0169)

- **R115.** *Only the owner's code in his runtime.* A package MUST load in the owner's
  runtime only when the owner approved its content to run as him
  ([principals](../security/principals.md#R72)): a store package (`#:source` or
  `#:load-path`) whose content hash, the one R56 trusts, is an approved library's. Every
  other store package MUST load in the sandbox, a `#:load-path` package included: its
  listed files, each checked against its digest as it is copied, are copied into the
  sandbox's own directory (`DATA/load-path/NAME`) and loaded from there, since the
  sandbox reads none of the owner's directories. With no sandbox such a package does not
  load: `package-loaded` fails with "NAME runs only in the sandbox, which this run does
  not have, unless you approve its content to run as you (approve-library)". Loads wait
  until the approvals file is read. A package approved this way is an owner package
  (`Editor::is_owner_library`), whatever `use-package` declared, and its `#:config` may
  call its functions, as Emacs's use-package has it.
- **R116.** *An Elisp library the init files load.* `elisp-package` in the owner's runtime
  MUST load a library only once the owner approved its content
  ([principals](../security/principals.md#R72)), asking through the core (protocol 23's
  `library-approval`) and waiting for his answer; approved, it loads unguarded as a
  package of its own named by its resolved path (an owner package: its commands carry no
  guarded label, its `defcustom`s are its settings), each file it reads checked against
  the approved digests; not approved, it is not loaded and the echo area says so and how
  to approve it ("... is not approved to run as you, and is not loaded; M-x
  approve-library approves it, then reload-init").

### 4.20 One manifest (2026-11-30, decision 0187)

- **R117.** *Powers and `#:grants`.* A store package's powers MUST be read from its main
  file as text with its manifest (R60): a control Lisp file's `define-package` `#:powers
  (POWER ...)`, an Elisp library's `;; Edom-Powers: (POWER ...)` header (one line, in the
  first 8000 characters, once), and, when the file names none, the owner's recipe for it
  (`package-recipes`' `("NAME" "SOURCE" ["PIN"] (POWER ...))`). POWER is written as a
  `#:grants` entry (R28), plus `(file "D" read)` and `(file "D" write)`, `~/` the home
  directory; a Lisp package's file grant reads and writes either way (model D7). A
  malformed list, a `#:setting` power (native packages only) or more than 64 powers is a
  manifest error (R60) that blocks the load. When the manifest names powers, what the
  package is given with the owner's trust MUST be: those powers when `#:grants` is empty;
  else exactly `#:grants`, each of which MUST be within a power named (the same, a file
  grant at or below a named directory, a program's arguments narrower than a named
  program's, or one grant of a kind named as a word): a `#:grants` naming another blocks
  the package with `use-package NAME: #:grants names G, which its manifest does not ask
  for: #:grants only narrows what a package asks for (POWERS)`, and nothing is asked. When
  the manifest names none, `#:grants` is the list (as before), and the trust question's
  last item ends ` (declared by you)`. The trust question (R57), the grants given with
  trust (R58), the kinds held (R70) and `list-packages` (R5's `grants:`) follow what is
  given; the kinds held are `#:grants`' until the manifest is read.
- **R118.** *Nothing by default.* A package whose manifest names no powers and whose
  declaration has no `#:grants` (an Elisp library without `Edom-Powers:` and without a
  recipe that says) MUST be given nothing beyond its own directory: its question says so
  and every kind of power is refused to it without a question (R70).
- **R119.** *Autoloads.* The commands an Elisp library's `;;;###autoload` cookies mark (a
  `defun` or `cl-defun` with an `(interactive` before the next form at column 0, a
  `define-minor-mode`, `define-globalized-minor-mode` or `define-derived-mode`; within the
  first MiB, 1000 of each at most), and a control Lisp file's `define-package` `#:exports
  (#:commands (NAME ...) #:modes (NAME ...))`, MUST become stubs (R37) once the package is
  fetched and while it is not loaded, unless a command of that name exists. The
  declaration's laziness is still R39's: with `#:defer` and no `#:commands` such a package
  loads on its first exported command.

### 4.21 Features of a Lisp package (2026-11-30, decision 0191)

- **R120.** *Features and upstream settings.* A control Lisp file's `define-package`
  `#:provides (FEATURE (FEATURE #:settings ((UPSTREAM OWN) ...) #:functions (NAME ...)) ...)`
  (either key, in either order; decision 0197 added `#:functions`, the upstream functions
  the package defines, spec/packages/model.md R8), read as text with
  its manifest (R60; at most 64 features, 64 settings and 64 functions each, names that are atoms), MUST
  make the package, while it is enabled, the provider of each FEATURE (design §8.7: an
  Elisp library of that feature is then refused, as for a native package's), and each
  UPSTREAM setting name another name of its own setting OWN (`PACKAGE-KEY`): `setopt`,
  `symbol-value`, describe-variable and the `setting` query of UPSTREAM are OWN's, and no
  note says that UPSTREAM is going (it is not a former name). A malformed `#:provides` is a
  manifest error (R60).
- **R121.** *Characters in a manifest.* The text reader of a control Lisp main file MUST
  read Racket's character literals (`#\(`, `#\)`, `#\space`) as one datum each: a
  parenthesis written as a character neither opens nor closes a list, so a package that
  compares characters is read as Racket reads it.

### 4.22 Packages in other languages (2026-11-30, decision 0193)

- **R122.** *The runtime field.* A package's main file MAY be `edom-package.sexp` (found
  after `NAME.rkt`, `main.rkt` and `NAME.el`, or named with `#:main`): a file of data, read
  as text as R60 reads a control Lisp file, holding one `define-package` form with the same
  keys (`#:version`, `#:description`, `#:powers`, `#:exports`, `#:provides`, `#:depends`)
  and `#:runtime (program FILE ARG ...)`, which it MUST have. FILE MUST be a relative path
  of a regular file of the package (no empty part, `.` or `..`, no control character, at
  most 255 bytes); each ARG a string of at most 1024 bytes with no NUL, at most 32 of
  them. When FILE starts with `#!`, the interpreter that line names MUST be an absolute
  path and not `env` (which would take the interpreter from the owner's `PATH`). A
  control Lisp file's `#:runtime` MAY only be `control`; a program there is a manifest
  error. Any of these errors is a manifest error (R60) and blocks the load. The registry
  lists such a package with kind `program`, whatever it declares of itself.
- **R123.** *Trust and load.* A program package MUST be trusted as any store package is
  (R56, R57: its content hash, which covers FILE), and its trust question MUST say it runs a
  program, naming FILE and its interpreter (`..., a program (bin/run) in a sandbox of its
  own, which asks to: ...`). Once trusted and loaded, the core MUST copy its listed files,
  each checked against the digest the owner trusted, into a directory beside its runtime's
  data directory that only the core writes, refuse the load if one changed ("FILE changed
  after you trusted it") or FILE is not listed, and start that copy of FILE as its
  runtime ([broker](../security/broker.md#R89)): never Racket, never the owner's runtime
  or the shared sandbox, whatever `approve-library` says, and as no other package's
  library (a package that needs it reaches it through the core by name). With no sandbox
  it does not load ("a package's program runs only in one"). The program says `hello` and
  `ready` with nothing between, and is then sent `load-package` (protocol 12) naming the
  copy; what it defines after is the package's, and it answers `package-loaded`.

## 5. State and persistence

**In memory**: the registry (native entries with their records, Lisp entries with what is kept
aside), settings by (package, key), the owner's disabled names, package state values, and the
use-package state (declarations, phases, loads, stubs, checked checkouts, the lock, questions,
declined answers, fetch jobs). Declined answers last until edom quits.

**On disk**, in the store (the app's is `~/Library/Application Support/edom/packages`, the
`packages` directory beside the session file; `--package-dir DIR` names another; a benched,
scripted or timed run has none unless named; never a directory of the owner's configuration):

```
STORE/
  packages.lock
  NAME/
    git/            a bare clone of the source
    COMMIT/         a checkout, 40 lowercase hex digits; files read-only
    COMMIT.tmp/     transient: a checkout being made
    git.tmp/        transient: a clone being made
    index.tmp       transient: the checkout's index
```

**The lock file** `packages.lock`, written whole (to `packages.lock.tmp`, then renamed):

```
lock      = header *line
header    = "# edom: the packages use-package fetched, at the commits they were fetched at (package-install, package-update, package-rollback). Written by edom." LF
            "# name" TAB "source" TAB "pin" TAB "commit" TAB "content" TAB "previous-commit" TAB "previous-content" LF
line      = name TAB source TAB pin TAB commit TAB content TAB prev-commit TAB prev-content LF
name      = store name (R50)
source    = the URL or path git was told (R52), not the declaration's spelling
pin       = pin / "-"            ; "-": the default branch
commit    = 40 lowercase hex
content   = "sha256:" 64 lowercase hex
prev-*    = commit and content / "-" "-"
```

Lines are sorted by name. Reading skips lines starting with `#`, blank lines, and lines that
do not have exactly 7 tab-separated fields, a valid name and a whole commit; a previous pair is
taken only when its commit is whole, and (R100) only when `content` and a previous content
are `sha256:` and 64 lowercase hex digits (checked since 2026-11-22, D7). An unreadable or
missing lock file is an empty lock. A lock that cannot be written says `packages.lock was not written: WHY`.

**The content listing**: for each regular file, sorted by path (bytewise), the line
`HEX  PATH` LF, HEX its lowercase SHA-256, two spaces, PATH relative with `/` (as
`sha256sum` prints). The content hash is over this text (R55).

**Trust and grants** are kept in the sealed grants file (the security part); `yes` saves,
`session` does not.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `package` | `No package named NAME (list-packages)` | R5 |
| `package` | `NAME: written for package API A, this edom has V` | R1 |
| `package` | `NAME needs D, which is disabled\|not installed[; and ...]: enable it first (package-enable)` | R6, R23 |
| `package` | `NAME is needed by A[, B]: disable it\|them first (package-disable)` | R8, R24, R77 |
| `bad-input` | `NAME has no setting KEY; it has: ...`; `NAME: SETTING takes KIND, not VALUE` | R12 |
| `bad-input` | `package-set takes a package name, a key and a value` | `package-set` without a string first |
| `not-granted` | `SETTING names a program edom runs, which only the owner sets ...` | R14 |
| `not-granted` | `remote-control-KEY is the owner's to set (in an init file, or with M-x package-set): not ORIGIN` | R14 |
| `bad-input`, `package` | `define-package: ...` | R20 |
| Racket `raise-user-error` | `define-package: ...` | R19 |
| syntax error | use-package's | R27, R28 |
| `bad-input` | `use-package NAME: ...` | R33, R35, R38, `use-package-declare` argument shapes (`#:hook takes ...`, `#:bind takes ("KEY" . COMMAND)`, `#:after ...`, `#:grants ...`, `#:commands takes names, not ...`) |
| `use-package-error` | `use-package NAME: ...`, stub and maintenance failures | R34, R35, R71, R74 to R79 |
| `load-failed` (in `package-loaded`) | the runtime's error text | R67, R68 |
| echo area only | fetch, trust, dependency and load messages | R43 to R49, R58, R63, R64, R69 |

## 7. Security

- **Principals.** A native package acts as `Principal::Core(NAME)`; git for the store as
  `Principal::Core("package-manager")`; a store package's Lisp code as the guarded principal
  NAME in the runtime; `#:config` as the init file that declared it.
- **Native packages are not confined.** They run in edom's process on the editor's thread
  with everything it can do. The facade's checks (R16) keep a well-behaved package to its
  manifest; they do not stop a hostile one. The manifest's `hosts` and `paths` are not checked
  (R87; D5, settled).
- **Programs** are the owner's to name (R14, R15): a package names none in code; settings of
  kind `Program` are set only from the owner's origins.
- **Untrusted input**: a fetched repository's files, a manifest read as text, `Package-
  Requires:` headers and the sources they name. Bounds: no code runs before trust (R56) and
  the runtime re-checks every byte it evaluates (R68); git runs no repository code (bare
  clone, hooks off, no submodules, no remote helpers, no prompts, no owner git
  configuration, R42); a source named by an untrusted manifest has no ssh and needs the
  owner's yes (R63); at most 32 dependencies per manifest and 8 levels; at most 10,000 files
  and 64 MiB per package, no links (R54); `http://` and `git://` refused (R52); names and pins
  restricted (R50, R51) so they cannot be git options or paths.
- **Questions** about trust and fetching are owner-only and answered only by a typed key.
- **Grants** are held to the declared kinds (R70).
- **Attackers** (threat model): a malicious repository named as a source, and the manifest
  of a package not trusted yet, are held by the core before trust (R97, R96, R63) and by the
  runtime's in-process guard after (runtime.md R93, the index of the guard). A planted lock line or checkout
  cannot run untrusted bytes (R92, R93). Availability is held by size as well as time: a
  repository costs at most 256 MiB of disk for its clone and 64 MiB for each checkout, and
  64 MiB of memory while its content is computed (R91).
- **Second pass (2026-11-21).** Bounds on reading a repository's manifest off the editor
  thread (R99); a worker that dies is a failed fetch (R100); one fetch per name and stale
  results discarded (R101, R102); what a manifest names is checked and cleaned before an
  owner-only question shows it (R103), and so is git's error text (R104); no secrets in
  sources (R105); one edom per store (R106); a durable lock (R107); no repository-local git
  configuration beyond the clone's (R108); no nested package directories (R109); setting
  origins by principal (R110); `use-package-declare` and `package-trust` owner-only (R111).

## 8. Performance

- Fetches, local content reads and hashing run on worker threads (`use-package NAME`); the
  editor thread only polls their results and step messages. Unchecked: no bench measures the
  poll.
- `enable`, `disable`, `on_set`, hooks and services of native packages run on the editor
  thread with no time bound. Unchecked.
- Bounds kept by count, not time: R43 (git time), R54 (files, bytes), R63 (dependencies,
  depth), R73 (16 calls and 16 events per package waiting on a hook).

## 9. Conformance

Test paths: Rust `file::test_name`; rackunit `file::"test-case"`.

| Rule | Test |
|---|---|
| R1 | `core/tests/packages.rs::a_package_of_another_api_version_is_listed_and_not_enabled` |
| R2 | `core/tests/packages.rs::enabling_registers_and_disabling_takes_everything_back`, `::a_package_disabled_before_it_loads_stays_disabled` |
| R3 | `packages/dist/src/lib.rs::tests::the_core_list_is_remote_control_off_by_default`; each package's own in its repository |
| R4 | `core/tests/package_model.rs::packages_are_registered_after_those_they_need_whatever_the_order`; each package repository's the_manifest_names_the_packages_its_crate_depends_on |
| R5 | `core/tests/packages.rs::the_management_commands_and_list_packages` |
| R6 | `core/tests/packages.rs::a_package_is_not_enabled_without_the_packages_it_needs` |
| R7 | `core/tests/packages.rs::settings_set_before_the_package_loads_apply_when_it_does` |
| R8 | `core/tests/packages.rs::a_package_disabled_before_it_loads_stays_disabled`, `::a_package_others_need_is_not_disabled_while_they_are_enabled` |
| R9 | `core/tests/packages.rs::enabling_registers_and_disabling_takes_everything_back`, `::a_binding_someone_else_changed_since_is_left_alone`; `packages/api/tests/api.rs::keys_bind_outside_a_command_and_go_with_the_package`, `::unbinding_remapping_and_prefix_maps_go_back_with_the_package` |
| R10 | `core/tests/packages.rs::a_hook_or_a_service_outside_a_package_is_refused`, `::events_and_services_are_named_listed_and_go_with_their_package` |
| R11 | `core/tests/settings.rs::the_kinds_check_and_name_themselves`, `::values_are_checked_against_their_types_with_errors_naming_them` |
| R12 | `core/tests/packages.rs::settings_set_after_apply_at_once_and_are_checked`, `::settings_set_before_the_package_loads_apply_when_it_does`; `core/tests/settings.rs::setopt_sets_a_package_setting_before_the_package_is_there` |
| R13 | `packages/api/tests/api.rs::settings_have_one_read_and_one_write_path`; `core/tests/lisp_settings.rs::a_package_setting_is_typed_set_read_and_described` (partial: the longest-prefix choice is unchecked) |
| R14 | edom-helia's a_program_is_granted_by_the_owners_setting_and_never_by_a_package; edom-helia's a_fetched_packages_code_cannot_name_a_program_and_the_owners_can; remote-control's part: `tests/integration/tests/remote_control.rs` (unchecked which test) |
| R15 | edom-helia's a_program_is_granted_by_the_owners_setting_and_never_by_a_package, edom-lsp's a_core_feature_runs_only_its_own_programs |
| R16 | `packages/api/tests/facade.rs::package_crates_do_not_depend_on_the_core`, `::only_front_ends_know_the_package_list`, `::packages_may_depend_on_each_other_but_not_on_the_rest`, `::packages_run_programs_only_as_themselves`, `::packages_do_not_allow_private_interfaces`, `::the_facade_hands_out_no_editor`, `::the_facade_names_editor_only_in_host`, `::every_event_and_service_has_its_package_side` |
| R17 | `core/tests/packages.rs::the_management_commands_and_list_packages` (native rows; store rows partly via `core/tests/use_package.rs`) |
| R18 | `core/tests/packages.rs::the_management_commands_and_list_packages` |
| R19 | `lisp/control/tests/control-test.rkt::"define-package declares the file loaded as a package"` |
| R20 | `core/tests/packages.rs::lisp_package_names_are_checked_and_reload_init_forgets_them` |
| R21 | `tests/integration/tests/use_package.rs::a_package_is_fetched_trusted_and_loaded_on_its_first_command` |
| R22 | `core/tests/packages.rs::lisp_packages_depend_on_native_and_lisp_packages`; `tests/integration/tests/lisp_packages.rs::a_lisp_package_needing_a_disabled_one_is_registered_disabled` |
| R23 | `core/tests/packages.rs::a_lisp_package_is_listed_and_disabling_takes_its_commands_and_keys_away`, `::a_lisp_package_disabled_before_it_loads_keeps_its_commands_and_keys_aside`; `core/tests/lisp_settings.rs::disabling_the_package_takes_its_settings_away_and_enabling_brings_them_back`; `tests/integration/tests/lisp_packages.rs::disabling_a_lisp_package_takes_its_commands_and_keys_and_enabling_brings_them_back` |
| R24 | `core/tests/packages.rs::lisp_packages_depend_on_native_and_lisp_packages` |
| R25 | `core/tests/packages.rs::lisp_package_names_are_checked_and_reload_init_forgets_them`; `tests/integration/tests/lisp_packages.rs::a_lisp_package_the_owner_disabled_stays_disabled_after_reload_init` |
| R26 | `tests/integration/tests/lisp_packages.rs::lisp_and_elisp_packages_are_listed_beside_the_native_ones` (the naming rule's fallbacks unchecked) |
| R27 | `lisp/control/tests/control-test.rkt::"use-package sends its declaration, then setopt for each #:custom (decision 0065)"` |
| R28 | the same, and `::"use-package's [remap ...], :prefix-map and #:bind-keymap (decision 0100)"`, `::"use-package's #:hook, #:bind, #:after, #:load-path, #:init and #:config (decisions 0080-0082)"` |
| R29 | `lisp/control/tests/control-test.rkt::"use-package sends its declaration, then setopt for each #:custom (decision 0065)"` |
| R30 | `lisp/runtime/tests/store-package-test.rkt::"#:config runs once its package has loaded, once (decision 0082)"`; `tests/integration/tests/use_package.rs::a_bound_key_loads_a_package_after_its_dependency_and_its_config_runs` |
| R31 | `core/tests/use_package.rs::bad_declarations_say_what_is_wrong` (the argument parse); LOAD: `lisp/control/tests/control-test.rkt::"use-package sends its declaration, then setopt for each #:custom (decision 0065)"` |
| R32 | `core/tests/use_package.rs::a_lazy_package_loads_on_its_first_command_and_runs_it` |
| R33 | edom-dired's one_form_configures_and_disables_a_built_in_package |
| R34 | edom-dired's one_form_configures_and_disables_a_built_in_package, edom-agda's a_declaration_enables_a_built_in_package_that_is_off_by_default |
| R35 | `core/tests/use_package.rs::bad_declarations_say_what_is_wrong` |
| R36 | `core/tests/use_package.rs::grants_it_did_not_declare_are_refused_without_asking`, `::disabling_sets_it_aside_and_deleting_removes_everything` |
| R37 | `core/tests/use_package.rs::a_lazy_package_loads_on_its_first_command_and_runs_it`, `::a_lazy_packages_major_mode_replaces_its_stub` (a major mode's `define-derived-mode` replaces its stub) |
| R38 | `core/tests/use_package_keywords.rs::bind_keys_load_the_package_and_a_modes_layer_is_bound_once_it_has_loaded`, `::prefix_maps_and_remaps_of_a_declaration` |
| R39 | `core/tests/use_package.rs::a_lazy_package_loads_on_its_first_command_and_runs_it` (the `#:demand`/`#:defer` cases unchecked in the core; their LOAD: `lisp/control/tests/control-test.rkt::"use-package of a built-in: #:mode only adds to auto-mode-alist; #:defer and #:demand"`) |
| R40 | `core/tests/use_package.rs::bad_declarations_say_what_is_wrong` (no store), `::a_package_is_fetched_at_its_pin_and_the_lock_keeps_it_there` |
| R41 | `core/tests/use_package.rs::a_package_is_fetched_at_its_pin_and_the_lock_keeps_it_there`, `::trust_is_pinned_to_the_content` |
| R42 | unchecked (the flags and environment); `core/src/package/store.rs::sources_are_read_and_dangerous_ones_refused` checks only the source refusals |
| R43 | `core/tests/use_package_keywords.rs::a_fetch_that_hangs_is_stopped_and_says_so_with_its_progress_shown`, `::a_fetch_shows_in_the_mode_line_and_progress_cancel_stops_it` |
| R44 | `core/tests/use_package.rs::a_package_is_fetched_at_its_pin_and_the_lock_keeps_it_there` (a changed origin and the missing-commit error unchecked) |
| R45 | `core/tests/use_package_keywords.rs::a_failed_update_leaves_the_package_as_it_was_and_rollback_still_works` (partial) |
| R46 | `core/tests/use_package.rs::trust_is_pinned_to_the_content` |
| R47 | `core/tests/use_package_keywords.rs::a_fetch_that_hangs_is_stopped_and_says_so_with_its_progress_shown`, `::a_fetch_shows_in_the_mode_line_and_progress_cancel_stops_it` |
| R48 | `core/tests/use_package.rs::a_package_is_fetched_at_its_pin_and_the_lock_keeps_it_there`; `core/src/package/store.rs::the_lock_file_round_trips` (pruning unchecked) |
| R49 | `core/tests/use_package_keywords.rs::a_failed_update_leaves_the_package_as_it_was_and_rollback_still_works` |
| R50 | `core/src/package/store.rs::names_pins_and_commits` (the 100-byte bound unchecked) |
| R51 | `core/src/package/store.rs::names_pins_and_commits` |
| R52 | `core/src/package/store.rs::sources_are_read_and_dangerous_ones_refused` |
| R53 | `core/tests/use_package_keywords.rs::a_load_path_is_read_as_it_is_and_trusted_by_its_content`, `core/src/package/store.rs::a_local_packages_build_directory_is_not_of_it` |
| R54 | unchecked (links, sizes, names) |
| R55 | `core/tests/use_package.rs::trust_is_pinned_to_the_content` (the exact listing format unchecked) |
| R56 | `core/tests/use_package.rs::nothing_runs_before_the_owner_trusts_it_and_only_a_typed_key_does` |
| R57 | `core/tests/use_package_keywords.rs::dependencies_are_fetched_trusted_in_one_question_and_loaded_first` (the exact wording partly) |
| R58 | `core/tests/use_package.rs::nothing_runs_before_the_owner_trusts_it_and_only_a_typed_key_does`, `::trust_is_pinned_to_the_content` |
| R59 | `core/tests/use_package.rs::trust_is_pinned_to_the_content` (rollback); re-asking after a no: unchecked |
| R60 | `core/src/package/store.rs::manifests_are_read_without_running_anything` |
| R61 | unchecked (the main-file errors) |
| R62 | `core/tests/use_package_keywords.rs::dependencies_are_fetched_trusted_in_one_question_and_loaded_first`, `::an_elisp_librarys_package_requires_are_fetched_from_the_recipes_built_ins_left_out` |
| R63 | `tests/integration/tests/use_package.rs::a_bound_key_loads_a_package_after_its_dependency_and_its_config_runs` (the question); the 32 and 8 bounds and ssh-off: unchecked |
| R64 | `core/tests/use_package_keywords.rs::a_dependency_too_old_missing_or_in_a_cycle_is_refused_clearly`; versions: `core/src/package/store.rs::manifests_are_read_without_running_anything` |
| R65 | `core/tests/use_package_keywords.rs::dependencies_are_fetched_trusted_in_one_question_and_loaded_first` |
| R66 | edom-dired's after_holds_a_package_until_the_others_have_loaded |
| R67 | `core/tests/use_package_keywords.rs::dependencies_are_fetched_trusted_in_one_question_and_loaded_first` (the protocol-12 refusal unchecked) |
| R68 | `lisp/runtime/tests/store-package-test.rkt::"a package loads when every file is as trusted, under its declared name"`, `::"a changed file, a file not listed, or a missing one is refused"`, `::"a file changed after loading is refused when it is read later"`, `::"a compiled/ directory of the package is never used"`, `::"an Elisp package's files are checked as each is read, not only before (decision 0084)"` |
| R69 | `core/tests/use_package.rs::a_lazy_package_loads_on_its_first_command_and_runs_it`, `::a_file_of_a_lazy_major_mode_loads_its_package_and_gets_the_mode` (a file's call in its buffer; one whose buffer was killed dropped); `core/tests/use_package_keywords.rs::a_call_is_not_run_late_once_the_owner_has_moved_on`, `::bind_keys_load_the_package_and_a_modes_layer_is_bound_once_it_has_loaded` |
| R70 | `core/tests/use_package.rs::grants_it_did_not_declare_are_refused_without_asking`; `tests/integration/tests/use_package.rs::a_package_the_owners_init_declares_loads_without_a_grant_refusal` |
| R71 | `core/tests/use_package.rs::a_lazy_package_loads_on_its_first_command_and_runs_it` (the success path; most failure messages unchecked) |
| R72 | `core/tests/use_package_keywords.rs::a_bind_keymap_key_loads_the_package_and_the_keys_are_read_in_its_keymap`, `::keys_waiting_for_a_keymap_stop_at_c_g_and_at_a_question` |
| R73 | `core/tests/use_package.rs::a_lazy_package_loads_on_its_hook_and_hears_the_event`; edom-dired's hook_pairs_run_the_packages_command_and_load_it_first (the 16 cap unchecked) |
| R74 | `core/tests/use_package.rs::trust_is_pinned_to_the_content`, `::disabling_sets_it_aside_and_deleting_removes_everything` |
| R75 | `core/tests/use_package.rs::trust_is_pinned_to_the_content` |
| R76 | `core/tests/use_package_keywords.rs::a_failed_update_leaves_the_package_as_it_was_and_rollback_still_works` |
| R77 | `core/tests/use_package.rs::disabling_sets_it_aside_and_deleting_removes_everything` |
| R78 | `core/tests/use_package.rs::disabling_sets_it_aside_and_deleting_removes_everything` |
| R79 | unchecked |
| R80 | edom-dired's one_form_configures_and_disables_a_built_in_package, edom-agda's a_declaration_enables_a_built_in_package_that_is_off_by_default |
| R81 | the same two (the store refetch after reload-init unchecked) |
| R82 | `lisp/control/tests/control-test.rkt::"use-package of a built-in: #:mode only adds to auto-mode-alist; #:defer and #:demand"` |
| R83 | `lisp/control/tests/control-test.rkt::"use-package of a built-in: #:mode only adds to auto-mode-alist; #:defer and #:demand"` |
| R84 | `core/tests/use_package_keywords.rs::an_elisp_librarys_package_requires_are_fetched_from_the_recipes_built_ins_left_out` |
| R85 | unchecked |
| R86 | `lisp/control/tests/control-test.rkt::"use-package's #:hook, #:bind, #:after, #:load-path, #:init and #:config (decisions 0080-0082)"` |
| R87 | revised: spec/packages/model.md R21's tests |
| R117 | `core/tests/use_package_powers.rs::the_trust_question_asks_for_what_the_manifest_asks_for_and_yes_grants_it`, `::grants_narrow_what_the_manifest_asks_for_and_never_widen_it`, `::a_package_that_asks_for_nothing_takes_its_grants_from_the_owner_and_says_so`, `::an_elisp_header_or_a_recipe_says_what_it_asks_for_and_cookies_what_loads_it` |
| R118 | `core/tests/use_package_powers.rs::an_elisp_package_without_edom_powers_gets_nothing_beyond_the_default` |
| R119 | `core/tests/use_package_powers.rs::an_elisp_header_or_a_recipe_says_what_it_asks_for_and_cookies_what_loads_it` |
| R120 | `tests/integration/tests/lisp_builds.rs::a_lisp_package_provides_a_feature_and_its_upstream_setting` |
| R121 | `core/src/package/store.rs::tests::characters_that_are_parentheses_are_characters` |
| R122 | `core/src/package/store.rs::tests::a_program_manifest_names_its_program_and_its_interpreter`, `tests/integration/tests/runtimes.rs::only_the_trusted_bytes_run_and_a_bad_runtime_field_is_refused`, `::a_program_runtime_asks_api_info_defines_a_command_and_edits_through_a_transaction`, `::a_script_runs_under_the_interpreter_its_hash_bang_line_names` |
| R123 | `tests/integration/tests/runtimes.rs::a_program_runtime_asks_api_info_defines_a_command_and_edits_through_a_transaction`, `::a_program_runtime_is_refused_what_its_manifest_does_not_grant`, `::a_program_that_is_silent_or_speaks_garbage_does_not_load`, `::a_script_runs_under_the_interpreter_its_hash_bang_line_names` |
| R88 | the transitions one by one: R40, R48, R49, R74 to R77's tests; `core/tests/use_package.rs::a_load_answered_after_a_delete_is_ignored` (`-> No` on `package-delete`); the machine as a whole unchecked |
| R89 | `core/tests/use_package.rs::a_load_answered_after_a_delete_is_ignored` (after `package-delete`), `::a_load_answered_after_a_disable_is_ignored`; declared again unchecked |
| R90 | untested |
| R91 | `core/src/package/store.rs::a_file_too_big_is_refused_before_it_is_read`, `::a_tree_too_big_is_refused_from_its_listing`, `::the_disk_a_clone_takes_is_measured`; a clone stopped by its size and git's output bound unchecked end to end |
| R92 | `core/tests/use_package.rs::trust_is_pinned_to_the_content`; `core/src/package/store.rs::the_lock_file_round_trips`; a planted or malformed lock line unchecked |
| R93 | `lisp/runtime/tests/store-package-test.rkt::"a changed file, a file not listed, or a missing one is refused"`, `::"a file changed after loading is refused when it is read later"` |
| R94 | the distribution's setopt_in_the_init_file_sets_settings_that_reload_init_takes_back, `::reload_init_keeps_a_setting_the_owner_changed_by_command`; `core/tests/packages.rs::settings_set_before_the_package_loads_apply_when_it_does`; the `#:custom` before-and-after case unchecked |
| R95 | `core/tests/use_package.rs::a_lazy_package_loads_on_its_first_command_and_runs_it` (the stub is replaced); the stub across `reload-init` unchecked |
| R96 | `core/tests/use_package_keywords.rs::dependencies_are_fetched_trusted_in_one_question_and_loaded_first` (the question); a local-path source unchecked |
| R97 | R42, R54, R56, R60, R63's tests (R42 and R54 themselves untested) |
| R98 | a statement of trust; untested |
| R99 | `core/src/package/store.rs::tests::deep_nesting_and_odd_hashes_are_refused_not_crashed_on` (the depth; the 1 MiB bound and the worker thread untested; the read is still on the editor thread) |
| R100 | `core/src/package/store.rs::tests::deep_nesting_and_odd_hashes_are_refused_not_crashed_on` (`short_hash`; the lock's hash check and the worker's `catch_unwind` untested) |
| R101 | untested |
| R102 | untested |
| R103 | `core/src/package/store.rs::tests::sources_with_passwords_or_format_characters_are_refused` (R52's part; the dependency's check before the question untested) |
| R104 | untested |
| R105 | `core/src/package/store.rs::tests::sources_with_passwords_or_format_characters_are_refused` |
| R106 | untested |
| R107 | untested |
| R108 | untested |
| R109 | untested |
| R110 | untested |
| R111 | `core/tests/principals.rs::only_the_owner_declares_packages_and_asks_their_trust_again` |

Rules no test checks: **R42, R54, R61, R79, R85, R87**. Partly checked (the parts named in the table
unchecked): R13, R14, R26, R39, R44, R45, R48, R50, R55, R59, R63, R67, R71, R73, R81.
Of the rules added on 2026-11-21: R90, R98 untested; R88, R89, R91, R92, R94, R95, R96, R97
in part.
Of the rules added in the second pass (2026-11-21): R99 to R111 untested.
Of the third pass's (2026-11-22): R112 and R113 checked in the fourth round.

| Rule | Test |
|---|---|
| R112 | `core/tests/use_package.rs::a_name_that_differs_only_in_case_is_refused` (declarations; a manifest's dependency goes through the same `declare_use_package`) |
| R113 | `core/tests/use_package.rs::an_older_edom_leaves_a_newer_lock_alone`, `core/src/package/store.rs::tests::the_lock_file_round_trips` |

Of the fourth pass's (2026-11-22): R114 untested.

| Rule | Test |
|---|---|
| R114 | `lisp/runtime/tests/client-test.rkt "a #:config that fails for a sandboxed package is said, and it is not counted loaded"` |
| R115 | `tests/integration/tests/boundary.rs::a_load_path_package_runs_in_the_sandbox_unless_approved`, `tests/integration/tests/use_package.rs` (every store package in the sandbox) |
| R116 | `tests/integration/tests/boundary.rs::an_init_files_library_runs_as_the_owner_only_once_approved`, the distribution's the_emacs_translations_and_the_elisp_library_work |

### Tests to tag

Checked again in the second pass (2026-11-21): the list the first pass left here is done but
for these, which check the rules named and carry no `spec:` comment for them:

- `core/src/package/store.rs::the_lock_file_round_trips`: R92
- `core/tests/packages.rs::settings_set_before_the_package_loads_apply_when_it_does`: R94
- `core/tests/use_package.rs::trust_is_pinned_to_the_content`: R92
- `core/tests/use_package.rs::a_lazy_package_loads_on_its_first_command_and_runs_it`: R95
- `core/tests/use_package_keywords.rs::dependencies_are_fetched_trusted_in_one_question_and_loaded_first`: R96
- `lisp/runtime/tests/store-package-test.rkt::"a changed file, a file not listed, or a missing one is refused"`: R93
- `lisp/runtime/tests/store-package-test.rkt::"a file changed after loading is refused when it is read later"`: R93
- the distribution's setopt_in_the_init_file_sets_settings_that_reload_init_takes_back: R94
- `tests/integration/tests/owner_config.rs::reload_init_keeps_a_setting_the_owner_changed_by_command`: R94

## 10. Divergences

Found in the second pass (2026-11-21):

- **Resolved on 2026-11-22 (branch `data-and-packages`), in part.** D6 (R99): `read_data`
  refuses lists nested more than 256 deep and `manifest_of` a control Lisp main file over
  1 MiB, so no crash; the read is still on the editor thread (left). D7 (R100): `short_hash`
  cuts by characters, `parse_lock` skips a line whose hashes are not `sha256:` and 64
  lowercase hex digits, and the fetch worker catches a panic as the fetch's failure (`an
  internal error (logged)`); the watchdog's spawn failure is left. D10 (R103), R52's part:
  a source with a format character or over 1,000 bytes is refused; the dependency's check
  before the question is left. D12 (R105): a source URL with a password is refused. D8, D9,
  D11, D13 to D18 are left. The texts as found:
- **D6 (R99): a crafted main file crashes or stalls edom before trust.** `fetch_done`
  (`core/src/package/use_package.rs:1403-1407`) calls `store::manifest_of` on the editor
  thread, from `use_packages_poll` (`core/src/browse.rs:865`). `manifest_of`
  (`core/src/package/store.rs:426-428`) reads the whole main file (up to R54's 64 MiB) and
  `read_data` (`store.rs:315-424`) collects it as a `Vec<char>` (4 bytes a character) with no
  bound on nesting; `Datum` (`store.rs:307`) has the derived, recursive `Drop`, so a `.rkt`
  main file of some 10^5 to 10^6 nested lists overflows the editor thread's stack when the
  parsed data is dropped: a process abort, not a panic. It happens before any trust question,
  for any repository the owner names (or `package-update`s to), and again at every start,
  since the lock's exact commit is checked out and read the same way: a crash loop until safe
  mode. `stored_manifest` (`use_package.rs:2832`, `package-autoremove`) reads likewise.
- **D7 (R100): a planted lock line can kill a fetch worker and leave the package `Fetching`
  for good.** `parse_lock` (`store.rs:600-627`) checks the name and commit only; `content`
  and the previous content are taken as written. On a content mismatch `fetch` formats
  `short_hash(want)` (`store.rs:1150`), which slices `&hex[..12]` by bytes
  (`store.rs:1209-1211`) and panics when byte 12 is inside a character (`sha256:aééééééé`).
  The worker closure (`use_package.rs:1283-1301`) has no `catch_unwind`: the result is never
  pushed, `running` never goes down, the phase stays `Fetching` and the mode line's reporter
  is never done. Any other panic in `store::fetch` does the same.
- **D8 (R101, R90, R88): fetches of one name overlap, and stale results are applied.**
  `use_packages_forget` (`use_package.rs:1170-1187`) clears every declaration while fetches
  run; the new init's declaration starts `Waiting` and `use_package_ensure` starts a second
  worker for the same name. A declaration again with another source sets `Waiting` whatever
  the phase (`use_package.rs:770-778`), with the same effect. Two workers share
  `NAME/index.tmp` and each `remove_tree`s the other's `git.tmp` or `COMMIT.tmp`
  (`store.rs:1026`, `:1129`). Results carry no generation (`jobs: (name, kind,
  result)`), so `fetch_done` (`use_package.rs:1361`) applies the old job's result to the
  new declaration. `package_delete` (`use_package.rs:2690-2706`) neither cancels a running
  fetch nor refuses while one runs: it removes `STORE/NAME` under the worker, and when the
  worker's `Ok` arrives `fetch_done` sets `Ready`, writes the lock line back and inserts the
  checkout, undoing the delete (`Deleted -> Ready`, which R88 does not allow).
- **D9 (R89, R102; D3 reopened in part).** Resolved (third round, 2026-11-22): `lisp_package_disable` and a declaration from another source stop waiting for a load that is out (`use_package_forget_load`), so its answer is ignored. As found: The fix of D3 (`use_package.rs:2318`) ignores a
  `package-loaded` only when the load is not `Loading`, and only `package_delete` resets the
  load (`use_package.rs:2705`). Disabling the package leaves it `Loading`
  (`core/src/package/lisp.rs:312-321`), so a load answered after `package-disable` binds the
  pending keys and runs the waiting calls of a disabled package; R89 says it is ignored. A
  declaration again keeps the load whatever its source (`use_package.rs:770-778`), so
  "declared again" is not ignored either. The cited test checks only the delete.
- **D10 (R103): the fetch question shows a manifest's raw text.**
  `package_fetch_ask_next` (`use_package.rs:1674-1707`) builds `D from S` from the
  manifest's unvalidated name and source string, and `declare_dependencies`
  (`use_package.rs:1597-1600`) queues it before `declare_use_package` checks either. A
  manifest string may hold line breaks (`\n` escapes, `store.rs:388`), any length and
  bidirectional controls; and `parse_source` (`store.rs:84`) refuses Cc and whitespace but
  accepts Cf, so a source with U+202E also reaches R57's trust question as written. The
  owner-only question R96 relies on can be made to show another path than the one fetched.
- **D11 (R104): git's standard error reaches the echo area whole.** `Git::run_watched`
  (`store.rs:858-905`) puts up to 64 KiB (`STDERR_LIMIT`, `core/src/process.rs:172`) of
  git's standard error, server `remote:` lines included, into the fetch's error, which goes
  to the echo area, `*Messages*`, `list-packages` and the registry error unchanged.
- **D12 (R105): sources with passwords are accepted.** `parse_source` (`store.rs:120-125`)
  takes any `https://` or `ssh://` URL as written; `https://user:TOKEN@host/...` is written
  to `packages.lock`, shown in the trust question and progress messages, and given to git
  on its command line.
- **D13 (R106): two edoms share one store.** `Args::package_dir`
  (`shell/src/run.rs:426-434`) gives every run that is not benched, scripted or timed the
  owner's store, while `Args::instance_lock` (`shell/src/run.rs:610-621`) takes no lock for
  a run given `--session-file` or `--web-dir`; nothing locks the store
  (`Editor::set_package_store`, `use_package.rs:544-566`). Such a run beside the owner's
  rewrites `packages.lock` whole from its own memory (`write_lock`, `use_package.rs:573-581`)
  and removes the other's transient directories. The grants file has the same seam
  (`Args::grants_file`, `shell/src/run.rs:413-420`; the security part's).
- **D14 (R107): the lock is renamed without being flushed.** `write_whole`
  (`store.rs:649-653`) writes and renames with no `fsync` of the file or the directory; the
  store is made with `create_dir_all` (`use_package.rs:550`) at the default mode, which for a
  `--package-dir` outside Application Support is 0755 under the usual umask.
- **D15 (R108): a planted `NAME/git/config` is read.** `git_command`
  (`store.rs:921-968`) passes no `core.fsmonitor=false`; the checkout (`git_with_index`,
  `store.rs:1162-1192`) runs with a work tree, so a `core.fsmonitor` set in the bare clone's
  own config runs a program. Needs write access to the store, which a local attacker with
  the owner's rights has anyway; listed because R92 and R93 claim planted store files cannot
  run code.
- **D16 (R109): nested package directories are not refused.** `declare_use_package`
  (`use_package.rs:654-676`) checks only that a `#:load-path` is absolute; the runtime's
  `store-dir-of` (`lisp/runtime/package.rkt:679-681`) takes the first directory in hash
  order that holds a path, so a file of the inner package is checked against, and loaded
  under the inspector of, whichever package comes first.
- **D17 (R110): a guarded caller's setting gets the init's origin while init loads.**
  `setting_origin_now` (`core/src/settings.rs:319-333`) tests `loading_init` before
  `foreign_lisp_caller`, so a guarded package's `setopt` of its own setting while the init
  files load (an `elisp-package` loaded from the init) is recorded as `Init`, which
  `reload-init` then resets as the init's (R94). Programs are not reachable this way (R14
  settings are native packages', which principals R17.4 keeps a guarded package from).
- **D18 (R111): remote control may declare packages and re-ask trust.** Resolved (security round 3, SEC-0133): `use-package-declare` and `package-trust` are in `OWNER_ONLY_GRANTS`. Tested: `core/tests/principals.rs::only_the_owner_declares_packages_and_asks_their_trust_again`. As first found: `OWNER_ONLY_GRANTS`
  (`core/src/principal.rs:235`) holds `trust-directory`, `untrust-directory` and
  `revoke-grant` only; with its `external` capability remote control's
  `remote_control_may_run_more` (`core/src/remote_control.rs:2634-2647`) lets a client run
  `use-package-declare` (a `#:source` of its choosing, `#:grants (files)`, `#:bind` over the
  owner's keys) and `package-trust`, after which the owner is asked "Trust package ..." with
  nothing saying who declared it.
- **R100 also: a watchdog thread that fails to start leaves git untimed.** `watchdog`
  (`store.rs:753-754`: "Without a thread to watch it, git runs untimed rather than not at
  all") drops a failed `spawn`, so neither R43's time nor R91's disk bound holds for that
  run. Rare (thread creation failing); listed as part of D7's "a worker's failure is a failed
  fetch".
- **R54 (spec corrected).** R54 said a package of 10,000 files was refused; R91, the message
  and the code (`store.rs:217`, `:795`) refuse more than 10,000. R54 now says so.

Found in the third pass (2026-11-22):

- **D19 (R112): store names are compared with their case.** Resolved (fourth round): `declare_use_package` refuses a name that folds (ASCII case) to one declared, locked or installed under another spelling, `NAME and OTHER differ only in case; edom's store cannot hold both`, before anything is fetched or removed. As found: `valid_name`
  (`core/src/package/store.rs:57-62`) allows upper and lower case;
  `declare_dependencies` (`core/src/package/use_package.rs:1594`, `:1597`) looks a
  dependency up in `declared` and the Lisp registry by exact name; `parse_lock`
  (`store.rs:642-672`) keys the lock by exact name; and every store path is
  `store.join(name)` (`prune`, `store.rs:1262-1279`; the fetch's clone and checkout). On
  the default APFS a manifest naming `Dash` beside the owner's `dash` makes the two share
  `STORE/dash`: the second's fetch removes the first's bare clone as having another
  origin, its prune removes the first's checkouts, and `package-delete Dash` removes
  `dash`. Content digests still keep other code from loading as `dash`; what is lost is
  the checkout under a package that is running or loads later, and every start fetches
  both again. Needs the owner to allow the dependency's fetch (R96's question).
- **D20 (R113): the lock has no version.** Resolved (fourth round): the lock's header says `# version 1` (`LOCK_VERSION`); a lock of a newer version is not parsed, never rewritten, and the packages it names are not fetched, with `packages.lock was written by a newer edom; it is left as it is and its packages are not fetched` said once; fields after the seventh are kept as written (`Locked::extra`). As found: `LOCK_HEADER` (`store.rs:50-53`) names the
  fields but no version; `parse_lock` (`store.rs:648-652`) skips any line without exactly
  7 fields, and `lock_text` (`store.rs:675-692`) writes back only what it parsed. An older
  edom reading a newer lock with an eighth field therefore sees an empty lock, resolves
  every pin anew (R41), and at the first fetch rewrites the lock without the newer lines.
  No untrusted code runs (R46 and trust still check content); the pins are lost.

Resolved on 2026-11-21 (first pass; checked again in the second, D3 reopened in part as D9):

- D1 (R91): `content_of` read each file whole before counting it. It now counts the file and
  takes its size from its metadata before reading, and reads no more than the room left
  (`core/src/package/store.rs::a_file_too_big_is_refused_before_it_is_read`).
- D2 (R91): nothing but the timeout bounded what git wrote. The checkout is refused from the
  tree's listing before it writes, the clone and fetch are stopped past 256 MiB on the disk,
  and git's output past 16 MiB (`::a_tree_too_big_is_refused_from_its_listing`,
  `::the_disk_a_clone_takes_is_measured`; decision 0159).
- D3 (R89): `package_loaded` applied a load answered after `package-delete`. It now ignores,
  and logs to `*Messages*`, any `package-loaded` for a package whose load is not `Loading`
  (`core/tests/use_package.rs::a_load_answered_after_a_delete_is_ignored`).

Fourth pass (2026-11-22). Checked against the code: D19 (`declare_use_package`'s case
check) and D20 (`LOCK_VERSION`, `Locked::extra`) have their cited tests
(`core/tests/use_package.rs::a_name_that_differs_only_in_case_is_refused`,
`::an_older_edom_leaves_a_newer_lock_alone`). A lock of today's read by the build before
(no version) takes `# version 1` as a comment and its lines as before. Not reopened.

- **D21 (R114).** Resolved (round 5, 2026-11-22): a `#:config` that raises is answered as the load's failure, `package-loaded` with the error `config-failed` "#:config failed: MSG", and, after `run-config`, "(NAME runs in the sandbox; reach it with setopt, keymap-set or run-command)" added (`run-configs-reporting`, `lisp/runtime/client.rkt`); the core says "package NAME failed to load: ..." and keeps it failed. The message does not yet name the function F (R114's exact words), and the reference's use-package page is not changed. As found: `run-config` runs the kept thunks with `call-as-package`
  (`lisp/runtime/package.rkt:1052-1056`) in the owner's runtime, where the package's
  definitions are not; an unbound function raises, and the failure goes to stderr only
  (`eprintf "edom: #:config of ~a failed: ~a"`, `lisp/runtime/client.rkt:1606-1614`), after
  which `package-loaded` says it loaded. R30's "MUST be said" is met as before only on
  stderr, in the single runtime too (`client.rkt:1572-1574`). SEC-0150 decided that the
  config reaches the package through the core; nothing tells the owner. Found by reading.

Ninth pass (2026-11-24). No divergence of this file was marked resolved in round 8. A package
`use-package` loads from a directory of the owner's (`#:load-path`) runs guarded in the
owner's runtime, where a hook's function and a thread it starts act as the owner
([principals](../security/principals.md) D26); the store's packages, in the sandbox, do not.

- **D22 (R14, R36, R70, R111; medium).** Tests that do not cross the boundary. R14's
  package side (`core/tests/grants.rs`, `core/tests/use_package_keywords.rs`), R36's
  refusals of undeclared grants (`core/tests/use_package.rs`) and R111's owner-only
  `use-package-declare` and `package-trust` (`core/tests/principals.rs`, principal set in
  the core) never send the request from a runtime through the host, where the package named
  becomes the principal. R70 has one test through a real runtime
  (`tests/integration/tests/use_package.rs`), for the owner's own declaration only. R110
  (setting origins by principal) has none. See principals D28. Found by reading.
