# Packages

edom has three kinds of package. A **Lisp package** is control Lisp (or an unmodified Elisp
library) that edom fetches with `use-package` and runs in its Lisp runtime. A **native
package** is a Rust crate compiled into edom over the package API. A **program package** is
written in any other language: a program that speaks edom's protocol, fetched like a Lisp
package and run in a sandbox of its own (decision 0193). All are enabled, disabled and
configured by name (`M-x list-packages`; decision 0039).

The guides walk through one of each: [a Lisp package](../guide/05-lisp-package.md) and
[a native package](../guide/06-native-package.md). This page is the reference. The control
Lisp side of both (`define-package`, settings, hooks, modes) is in
[`lisp-api.md`](lisp-api.md).

The package interfaces are young: the native API has changed version many times in a few
days. Expect breaking changes. Since decision 0182 every native package but the core's own
(remote-control) is a repository of its own, `https://github.com/edom-editor/edom-NAME`,
and an app is a distribution crate naming edom-shell and its packages
(`docs/design/package-model.md` §8): edom's is `https://github.com/edom-editor/dist`, which
`just app` clones into `distribution/` and builds with the checkout's own crates (decision
0199).

## Packages from elsewhere: use-package

Packages that are not built into edom are fetched with `use-package` (decision 0065;
[`lisp-api.md`](lisp-api.md#packages) has the declaration and what an author publishes).

- **Kinds.** A `#lang control` package (`NAME.rkt` or `main.rkt` at the repository's root),
  an unmodified Elisp library (`NAME.el`) for elisp-lite, or a program package
  (`edom-package.sexp`, [below](#packages-in-other-languages)). Native packages are compiled
  in and are not fetched.
- **Where.** `~/Library/Application Support/edom/packages/NAME/COMMIT/`, beside a bare clone
  `NAME/git`, and `packages.lock`. Nothing is written into `~/.edom`.
- **Reproducible.** The lock records source, pin, commit and content hash. While the
  declaration keeps its source and pin, every start has exactly that commit, checked by its
  hash. Updating is explicit (`package-update`, `package-update-all`) and can be undone
  (`package-rollback`).
- **Trusted.** Nothing of a package runs until you trust its content hash, in a question
  only a typed key answers. New content (an update) is asked about again. The trust is a
  grant (`list-grants`, `revoke-grant`). See [guide 7](../guide/07-trust.md) for what that
  trust does and does not protect against.
- **Held to its grants.** The kinds of grant it declares (`network`, `processes`, `files`) are
  all it may ask for; exact grants (`(process "git")`) come with the trust.
- **Lazy.** With `#:commands`, `#:modes`, `#:hook` or `#:bind` it loads at first use, as
  use-package's `:commands`, `:hook` and `:bind` and lazy.nvim's `cmd`, `event`, `ft` and
  `keys` do; `#:after` holds it for other packages (decisions 0080, 0081).
- **Dependencies.** Its manifest's `#:depends`, read as text, names packages with versions
  and sources. They are fetched, trusted in the same question and loaded first; cycles and
  versions that are too old are refused (decision 0083). A fetched Elisp library's
  `Package-Requires:` are fetched with it from `package-recipes`; what elisp-lite has built
  in is left out (decision 0104).
- **Fetches.** git is stopped after `package-fetch-timeout`; the steps show in the echo
  area and the fetch in the mode line; `C-g` right after the command that started it, or
  `M-x progress-cancel`, stops it. A failed update leaves what was there (decisions 0084,
  0102).
- **Local.** `#:load-path` uses a directory as it is, trusted by its content hash.

| Emacs / lazy.nvim | edom |
|---|---|
| `(use-package foo :vc (:url ...) :pin ...)`, `{ "someone/foo", tag = ... }` | `(use-package foo #:source "github:someone/foo" #:pin "v1.2")` |
| `:load-path`, `dir =` | `#:load-path "~/src/foo"` |
| `:commands`, `cmd =` | `#:commands`, `#:modes` |
| `:hook`, `event =` | `#:hook (prog-mode (text-mode . foo-mode))` |
| `:bind`, `:bind*`, `keys =` | `#:bind (("C-c f" . foo-do) :map foo-mode-map ...)`, `#:bind*`; `[remap cmd]`, `:prefix-map`, `:prefix`, `:menu-name` |
| `:bind-keymap`, `:bind-keymap*` | `#:bind-keymap ("C-c p" . foo-command-map)`, `#:bind-keymap*` |
| `:after`, `dependencies =` (load order) | `#:after (bar)`, `(:all ...)`, `(:any ...)` |
| `:init`, `init =` / `:config`, `config =` | `#:init ...`, `#:config ...` |
| `Package-Requires:`, `dependencies =` | `define-package #:depends ((bar "1.2" #:source ...))`; an Elisp library's `Package-Requires:` through `package-recipes` |
| `:custom`, `opts =` | `#:custom` |
| `:disabled`, `enabled = false` | `#:disabled #t` |
| `:demand`, `lazy = false` / `:defer`, `lazy = true` | `#:demand #t` / `#:defer #t` |
| `:mode`, `ft =` | `#:mode ("\\.foo\\'" . foo-mode)` (for a built-in package, only `auto-mode-alist`) |
| `lazy-lock.json`, `:Lazy restore` | `packages.lock`, `package-rollback` |
| `package-install`, `package-delete`, `package-autoremove`, `package-update(-all)` | the same names |

Not done: `:defer N` as a delay (any true `#:defer` is `#:defer #t`), `:ensure` (every declared package is ensured),
`:if`/`:when` (use Racket's `when`), signed tags, fetching several packages over one
connection, recipes looked up in MELPA.

## Packages in other languages

A package may be written in any language that can read and write edom's protocol
([`protocol.md`](protocol.md): length-prefixed s-expression frames). Its repository holds
the program and `edom-package.sexp`, a file of data (not code) with one form:

```racket
;; edom-package.sexp
(define-package toy
  #:version "1.0"
  #:description "A package written in Python"
  #:runtime (program "bin/toy.py" "--quiet")
  #:powers ((process "git"))
  #:exports (#:commands (toy-do)))
```

The keys are a control Lisp `define-package`'s ([`lisp-api.md`](lisp-api.md#packages)), and
`#:runtime (program FILE ARG ...)`, which it must have: FILE is a file of the package,
relative to its directory; each ARG a string passed as it is (no shell reads it). A script
whose first line is `#!/ABSOLUTE/PATH/interpreter` runs under that interpreter; `#!/usr/bin/env`
is refused, since it would take the interpreter from your `PATH`. The owner declares it as
any package from elsewhere:

```racket
(use-package toy #:source "github:someone/toy" #:pin "v1.0")
```

- **Trust.** Its trust question says it runs a program and names it (and its interpreter).
  Nothing of it runs before your typed yes.
- **What runs.** The core copies the package's files, each checked against the digest you
  trusted, into a directory only the core writes, and starts that copy of the program as
  `FILE --socket-fd 0 --id-base N ARG ...` under Seatbelt (`lisp-host/sandbox/program.sb`):
  it reads its own files and writes only its own data directory, has no network and runs no
  other program, and is given the sandbox's environment and nothing else of edom's. Its
  standard input is its connection to the core.
- **What it may do.** Whatever the protocol offers, as the package: its runtime is its own,
  every request on it is `Principal::Package(NAME)`'s and is held to its manifest's powers,
  as a sandboxed Lisp package's are. It reaches files, hosts and programs only through the
  core (`file`, `net`, `process-start`).
- **The conversation.** It says `(hello (protocol 29) (runtime "..."))`, reads `welcome`,
  says `(ready)`, and is sent `load-package`; it then defines its commands (`define-command`,
  ids from its `--id-base`), answers `(package-loaded (name "toy") (ok))`, and serves
  `invoke`s with `ops`, `query` and `done`. The query `api-info` returns every operation the
  protocol has, with its arguments, types, effect class and the grants it needs, as data
  from which a client library can be generated (as Neovim's `nvim_get_api_info`).
- **Its end.** A program that does not say `hello` and `ready` within 10 s, or sends what is
  not a message, does not load; one that exits stops its runtime alone, its commands fail
  until `restart-lisp`, and it is not started again by itself.

`tests/integration/src/bin/edom-test-runtime.rs` is a small client written with Rust's
standard library alone, as a runtime in another language would be.

## Writing a native package

[Guide 6](../guide/06-native-package.md) builds a small one, `tally`
(`packages/api/tests/guide/`), with its tests. This section is the reference.

A native package is a crate under `packages/` over the package API, `edom-api`
(`packages/api`; decisions 0039, 0059, 0090, 0091). It has the seven concepts of the
control Lisp under the same names: package, command, setting, variable (Lisp only), keys,
hook and mode. A native package runs in edom's process, on the editor's thread, with
everything the process can do: the API's capability checks keep a well-behaved package to
its manifest, and do not confine a hostile one.

**The API is `edom_api::Ed`.** The core lends one to everything a package hands it: a
command's handler, an event's handler, a service, a prompt's answer, a mode's state, a
menu group's condition, `enable`, `disable` and `on_set`. `&mut Ed` may change the editor;
`&Ed` only reads it. Its methods are all a package may do, one documented `impl` block per
concept (`packages/api/src/ed/`; each method is an operation of the catalogue,
`api/catalogue/GROUP.sexp`, and those that forward to the core are generated into
`ed/gen/`, decision 0183):

| Concept | Methods (some) |
|---|---|
| the package | `package_state`, `set_package_state`, `package_enabled`, `packages` |
| commands | `define_command`, `advise`, `unadvise`, `unadvise_named`, `command`, `run_command_with_args`, `where_is` |
| settings | `setting::<T>`, `setting_value`, `setting_spec`, `set_setting` (core names and `PKG-NAME`) |
| keys | `keys(layer, &[(key, command)])` (`"<remap> <cmd>"` too), `unbind_key`, `bind_keymap`, `command_remapping`, `define_layer`, `set_layer_enabled_in`, evil's states |
| hooks and services | `add_hook::<event::E>`, `provide::<service::S>`, `define_hook::<E>`, `run_hook::<E>`, `providers::<S>`, `event`, `hook_functions` |
| modes | `define_mode`, `define_major_mode`, `set_major_mode`, `mode_on`, `major_mode`, `derived_mode_p` |
| buffers | `buffer`, `buffers`, `create_buffer`, `draw_buffer`, `set_drawn_point`, `switch_to_buffer` |
| text | `apply_ops`, `edit`, `set_point`, ranges, the kill ring, journals, input methods |
| files and projects | `visit_file`, `save_buffer`, `project_root`, project environments, trust |
| windows | `split_window`, `fit_window_to_buffer`, `select_window`, `set_popup`, workspaces, `define_face`, `faces`, `define_mode_line_segment` |
| prompts and messages | `prompt`, `confirm`, `pick_places`, transients, `set_message` |
| processes | `start_process_to`, `process_send`, `process_forget`, `make_progress_reporter`, `cancel_progress` |
| the web | `browse`, `web_open`, `web_capture_pdf`, profiles |
| capabilities | one facade each (API 31): `files()`, `net()`, `processes()`, `secrets()`, `trust()` (to read), `waker()`, `may_run(principal, program)`; never the broker whole nor the grants, which are the owner's |

The core's `Editor` is not in the facade, and nothing in the facade hands one out, so the
compiler holds the boundary. Front ends and tests, which hold the editor, register
packages with `edom_api::host::register` and call a package's own interface with
`editor.api()` (or `editor.view()` to read).

1. **The crate.** `packages/NAME/Cargo.toml` depends on `edom-api` and `edom-protocol`
   (and on the crates of packages it uses, which its manifest then `depends` on), never on
   `edom-core`; its tests may use the core and `edom-dist` (`editor_with`). Copy edom-wgrep's.
   `packages/api/tests/facade.rs` fails on a dependency on the core, on `edom_api::host`
   in a package, and on `allow(private_interfaces)`: split an extension trait into a
   public one and a `pub(crate)` one instead (bookmarks' `BookmarkCommands` and
   `BookmarkCommandsInternal`). A package's extension traits are implemented for
   `Ed<'_>`: `impl MyPackage for Ed<'_> { .. }`.
2. **The package**: an `edom_api::package::NativePackage` of a manifest, `enable`, and
   optionally `disable` and `on_set`, each a function of `&mut Ed`. The manifest says its
   name, version, summary, the programs, hosts and paths it reaches, its settings and the
   packages it depends on. Everything `enable` registers (commands, layers, keys, hooks,
   services, modes, state) is recorded against the package and taken back when it is
   disabled; keys it unbinds are bound again.
   **Programs** (decision 0101): the package runs, as its own principal
   (`Principal::Core(NAME)`, the only principal `edom_api::process` has, handed to the
   choke point as `&Principal::Core(NAME).into()`; never another's, never `std::process`), the manifest's
   `programs` (by file name) and `program_paths`, which registering it grants, and what its
   settings of kind `SettingKind::Program` name as you set them
   (`.programs_for(&["lsp"])` lends one to another package). A package cannot name a
   program itself: `set_setting` refuses a `Program` setting, and a fetched Lisp package's
   `setopt` of one is refused too. Make anything configurable that names a program a
   `Program` setting; `ed.may_run(&Principal::Core(NAME), program)` asks.
3. **Commands**, with the builder:

   ```rust
   ed.define_command(
       Command::new("my-thing", Effect::Reversible, "Do my thing.", here!())
           .keys(&[(GLOBAL_LAYER, "C-c m")])
           .run(|ed, inv| my_thing(ed, inv.buffer)),
   );
   ```

   The effect class is the same as Lisp's: `Pure`, `Local`, `Reversible`, `External`.
   `ed.advise(name, AdviceHow::Around, |ed, inv, next| .., AdviceProps::default())` puts
   Emacs's advice (any of nadvice's combinators, with `depth` and `name`) on a native command
   or function, wherever it is run through the registry (decision 0185); `ed.unadvise(id)`
   takes it back.
4. **Settings** are `SettingSpec::new(name, kind, default, doc)` in the manifest (`.local()`
   for a buffer's own), set with `(setopt NAME/key value)` or `ed.set_setting("NAME/key",
   value)` and read when used with `ed.setting::<T>("NAME/key")`; the core's settings by
   the same functions. `on_set` only does what must happen at once (a file read, a thread
   started); the package keeps no copy (decision 0054).
5. **Keys** beyond a command's own: `ed.define_layer(layer, precedence)` and
   `ed.keys(layer, &[(key, command), ..])`, Emacs's `keymap-set`; `"<remap> <kill-line>"`
   as the key remaps a command where the layer applies; `ed.unbind_key(layer, key)` is
   `keymap-unset`; `ed.bind_keymap(layer, "C-c p", "my-prefix-map")` binds a key to a layer
   enabled nowhere, a prefix map (decision 0100). Evil's layers exist in every editor, so a
   package binds its evil keys in `enable`.
6. **Long jobs** (decisions 0102, 0179): `ed.spawn_job(Job::new("index").progress_range(
   "Indexing", (0, n)), |ctx| work(ctx), |ed, found| ..)` runs the work on a thread of its
   own and `then` back on the editor's thread; the work posts what it has meanwhile with
   `ctx.post(|ed| ..)`, updates `ctx.reporter()`, and checks `ctx.is_cancelled()` between
   steps. `C-g` right after the command that started it, a remote `cancel` of its request
   and `progress-cancel` cancel it, and nothing of it runs once the package is disabled.
   A program run to its end is a `Run` (`.limit`, `.deadline`, `.token(ctx.token())`)
   through `processes().run_bounded`, or `ed.compilation_start` when its output goes to
   a buffer. Emacs's `executable-find` is `processes().executable_find("NAME", dir)`
   (decision 0195): the absolute path of the program on exec-path (`exec_path(dir)`: the
   `PATH` a program started in `dir` gets, its project's environment's first, then the
   places nix, Homebrew and cargo install programs); finding is not running it, which
   still needs the program in the manifest's powers. The rest of the shared machinery (`display_buffer`, `set_diagnostics`,
   `set_locations` for `next-error`, `restore_text`) is in spec/packages/model.md §3.1.
7. **Hooks**: `ed.add_hook::<event::AfterSave>(|ed, buffer| ...)` for an event many hear;
   `ed.provide::<service::Save>(|ed, buffer| ...)` to answer a question the core asks
   (decision 0056). A package that keeps a buffer in step with its file itself answers
   `service::WatchesFile` and hears `event::FileChangedOnDisk` (the file's text, or
   nothing when it is gone) from auto-revert's watcher instead of a revert (decision
   0196). Each event's and service's `Hook::Function` or `Provide::Function`
   says what the function is called with; a service that only answers is lent `&Ed`.
   **A package defines its own** (decision 0148) with a type that implements
   `edom_api::package::Hook` or `Provide` (its `NAME` and `Function`), and runs it with
   `ed.run_hook::<E>(|ed, f| f(ed, ..))` (each subscriber as its package) or asks it with
   `ed.providers::<S>()`; the packages that depend on its crate subscribe and provide as
   they do for the core's. `edom_vc::VcBufferService` is one: `vc` and `magit` say what
   their buffers are, and `vc` answers the core's `DefaultDirectory`, `KeepInSession` and
   `BufferIcon` for all of them. A package's events are for native packages; Lisp's
   `add-hook` knows the core's.
8. **Faces** (decision 0149): `ed.define_face(FaceSpec::new("my-mark", "Doc.")
   .inherit("keyword").bold(true))` in `enable` defines a face the `face` property and
   ranges may name, Emacs's `defface`; colours are `FaceColor::theme("error")` (one of the
   theme's), `FaceColor::Fixed { light, dark }` or `FaceColor::Tint { light, dark }` (a
   background tinted as far as keeps the text readable). The renderer draws any face
   defined; the face goes when the package is disabled.
9. **The mode line** (decision 0150): `ed.define_mode_line_segment(name, place, order,
   priority, show)` adds a segment, as doom-modeline's: `show` is a function of `&Ed` and
   the buffer, asked each frame (it reads what the package keeps and does no I/O), that
   returns the pieces to show, each a `mode_line::SegmentText` with a face, an icon and
   the command a click runs. `place` is `Left` (after the buffer's directory) or `Right`
   (before the mode); `order` places it among the others there, lower first; `priority`
   says how long it stays in a narrow window, lower going first (the branch 20, the
   project 30, most of the right end 40, the diagnostics 110). A click on a part the core
   draws runs what `service::ModeLineClick` says for it, if a package says (dired takes
   `dir`).
10. **The session** (decision 0151): `ed.noninteractive()` says whether the session is one
   the owner sees (Emacs's `noninteractive`: true in tests, benches and scripted runs);
   do what only the owner's session should (start a server, look for a program outside
   `PATH`, fetch ahead) only when it is false. `ed.user_data_dir()` is where the session
   keeps its files (Emacs's `user-emacs-directory`; `None` keeps nothing): the default
   place of a package's file when its setting is unset. `event::AfterInit` is Emacs's
   `after-init-hook`, run once the init files have loaded; a package enabled later checks
   `ed.init_done()` and does it then. The front end says these before it registers the
   packages; a package is never configured by name from outside.
11. **Input methods** (decision 0152): `ed.define_input_method(name, title, about,
   parent, source)` defines one, as quail's `quail-define-package`: `title` is what the mode
   line shows while it is on, `parent` the method whose translations it takes in too
   (`InputMethod::TEX`), and `source` makes, on the editor's thread (reading the package's
   settings), an `input_method::InputSource` that the core asks on a thread of its own, as
   the package: its `stamp` (what the table is built from, so a cache built from the same
   is used), its `origin`, and its pairs (`build`, lent the parent's with
   `load.parent_pairs()`). Lisp files are read with `input_method::elisp::read_forms`. The
   core caches, types and draws; the method goes when the package is disabled. Agda's is
   `packages/agda/src/input.rs`.
12. **Modes**: `ed.define_mode(Mode::new("my-mode", "Doc.", here!()).lighter(" My"))?` makes
   the command, the setting, `my-mode-hook` and the `describe-mode` entry (decision 0057);
   `.buffer_state(get, set)` when the package keeps whether it is on.
13. **State**: `ed.set_package_state(MyState::default())` in `enable`, read with
   `package_state::<MyState>()`; it goes when the package is disabled. A buffer the
   package draws itself (a listing, a log) changes with `ed.draw_buffer(buffer, |b| ..)`,
   outside the undo log; text you edit goes through `apply_ops` or `edit`.
14. **The list**: name the crate in a distribution's `main.rs`
   (`edom_dist::main!(edom_vc, edom_magit, my_package)`) and its `Cargo.toml`; the core
   registers each package after those it depends on, whatever the order. The crate lives in
   a repository of its own, named `edom-NAME` if it re-implements nothing outside edom or
   stands in for an Emacs feature (`Manifest::provides`, design §8.7), with a test that runs
   `edom_test_support::facade::check_crate` on it. `PACKAGE_API_VERSION` (35, `edom-api`'s
   crate version 0.35) is the facade's version a manifest is checked against; raise it when
   a change to `packages/api` breaks packages.

## The packages

edom's own binary has one native package, `remote-control` (the switch and settings for
`edom-ctl`'s socket), off by default. The others are repositories of their own (decision
0182), each with its README and its spec (`docs/spec/packages/NAME.md`), put into an app by
a distribution. Each is published as `https://github.com/edom-editor/NAME`, its crates
named by git URL (branch `main`, commits pinned by `Cargo.lock`); the owner works on them in
`~/edom-packages/NAME`, where they name edom and each other by path.

## The distribution

`just app` and `just app-dist` build from a distribution (decision 0199): `EDOM_DIST` when
set, else `~/edom-packages/dist` when it is there, else `distribution/` in the checkout
(gitignored), cloned from `https://github.com/edom-editor/dist` when absent. `just
fetch-dist` clones or updates that clone. `scripts/dist.sh` runs cargo on it with each of
edom's crates patched to the checkout, so the app's Rust and its bundled Lisp are one
revision, and the packages are at the commits the distribution's `Cargo.lock` pins.
`EDOM_DIST=none just app` builds the core alone.


| Package | Repository | Stands in for |
|---|---|---|
| `edom-agda` | `~/edom-packages/edom-agda` | `agda2-mode` |
| `edom-bookmark` | `~/edom-packages/edom-bookmark` | `bookmark` |
| `edom-dired` | `~/edom-packages/edom-dired` | `dired` |
| `edom-envrc` | `~/edom-packages/edom-envrc` | `envrc` |
| `edom-helia` | `~/edom-packages/edom-helia` | `helia` |
| `edom-jinx` | `~/edom-packages/edom-jinx` | `jinx` |
| `edom-latex` | `~/edom-packages/edom-latex` (a control Lisp package since decision 0191: declared with `use-package`, `#:source "github:edom-editor/edom-latex"`, not in the distribution) | `tex`, `latex` |
| `edom-lsp` | `~/edom-packages/edom-lsp` | `lsp-mode` |
| `edom-magit` | `~/edom-packages/edom-magit` | `magit` |
| `edom-majutsu` | `~/edom-packages/edom-majutsu` | `majutsu` |
| `edom-marginalia` | `~/edom-packages/edom-marginalia` | `marginalia` |
| `edom-review` | `~/edom-packages/edom-review` | none: reviewing a change with an agent |
| `edom-vc` | `~/edom-packages/edom-vc` | none: what the porcelains share |
| `edom-wgrep` | `~/edom-packages/edom-wgrep` | `wgrep` |

A package is `edom-NAME` everywhere: `(use-package edom-helia)`, `M-x package-enable`,
its settings (`(setopt edom-helia-author "me")`). Its commands keep their Emacs names, and
the upstream option names its manifest maps (`helia-notes-default-root`,
`magit-diff-refine-hunk`) are aliases of its own settings. Until the next version the old
names (`helia`, `helia-author`) still work, with a note in `*Messages*` that they are going.
Those off by default (`edom-agda`, `edom-helia`) are turned on by `(use-package NAME)` in
an init file (decision 0128).
