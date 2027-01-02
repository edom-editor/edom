# The package API (`edom_api`)

The crate `edom-api` (`packages/api`) is everything a native package may use of the editor.
This file states it as a contract between the core and the packages: what a package is,
what it may call, what the core does with what it registers, and the rules the facade test
(`packages/api/tests/facade.rs`) holds every package crate to. Decisions 0039, 0041, 0043,
0054, 0056, 0059, 0090, 0101, 0133, 0147, 0148 and 0151 give the reasons.

## 1. Scope

In scope: the types `NativePackage`, `Manifest`, `SettingSpec`, `SettingKind`, `Hook`,
`Provide`, `Command`, `Mode`, `Prompt`, `transient::Menu`; the editor as lent to a package
(`Ed`) and the groups of its methods; registration, enabling, disabling and settings as the
core carries them out for a native package; the version number `PACKAGE_API_VERSION`; and
the structural rules on package crates.

Not in scope: what each package does (one file each in this directory); the Lisp side of
packages (`define-package`, `use-package`; `docs/reference/lisp-api.md`); the
behaviour behind each `Ed` method, which is the core's (`edom_core::Editor`) and is
specified with the core. Here an `Ed` method's contract is only what the facade adds:
which borrow it needs and that it forwards to the core.

## 2. Terms

- **Package**: a Rust crate under `packages/NAME/` with a `Cargo.toml`, other than
  `packages/api` and `packages/dist`.
- **Front end**: a crate that makes an `Editor` for a session: `shell`, `bench`,
  `tests/integration`, `tests/example-config`.
- **Lent editor**: an `Ed<'a>`, holding either `&mut Editor` (lent as `&mut Ed`) or
  `&Editor` (lent only as `&Ed`).
- **Running package**: the package whose code the core is running (its `enable`, `disable`,
  `on_set`, or a handler it registered). What is registered while a package is running is
  **recorded against** it.
- **Owner's value**: a setting value whose origin is the owner (an init file, an owner's
  command such as `M-x package-set` or `customize-set-variable`, the session); not a
  package's code and not the remote-control client.
- **Full setting name**: `PACKAGE-KEY` for key `KEY` of package `PACKAGE`; `KEY` alone for
  a core setting (decision 0133).

## 3. Interface

### 3.1 The package

```rust
pub struct NativePackage {
    pub manifest: fn() -> Manifest,
    pub enable: fn(&mut Ed<'_>) -> Result<(), WireError>,
    pub disable: Option<fn(&mut Ed<'_>)>,
    pub on_set: Option<fn(&mut Ed<'_>, &str) -> Result<(), WireError>>, // OnSetFn
}
```

Each package crate exports `pub fn package() -> NativePackage`.

`Manifest` fields: `name` (lowercase, no spaces; also the principal's name), `version`,
`summary` (one line for `list-packages`), `api: u32`, `enabled_by_default: bool`,
`programs` (compared by file name), `program_paths` (absolute paths only), `hosts`,
`paths`, `settings: Vec<SettingSpec>`, `depends: Vec<&str>` (package names).
`Manifest::new(name, version, summary)` sets `api = PACKAGE_API_VERSION`,
`enabled_by_default = true` and every list empty.

`SettingSpec::new(key, kind, default, doc)`; `programs_for` lists other packages that may
run the program a `Program` setting names. `SettingKind` is one of `Bool`, `Int`, `Number`
(whole, or a decimal kept as a string), `Str`, `Path` (`~/` expanded by the package),
`Choice(&[&str])`, `Size` (rows, or `"N%"` with N in 1..=100), `ListOf(&kind)`,
`Or(&[kind])` (first kind that takes the value), `Cons(&a, &b)`, `Any`, `Program`.

### 3.2 Events and services

`trait Hook { const NAME: &str; type Function; }` and
`trait Provide { const NAME: &str; type Function; }`. The core's events are the types in
`package::event` and its services those in `package::service`; a package may define its own
by implementing either trait on a type of its crate.

Core events with their package-side function (all lent `&mut Ed`):
`PostCommand()`, `AfterLispBatch()`, `BackgroundPoll() -> bool`,
`Waker(&BackgroundWaker)`, `KillBuffer(BufferId)`, `VisitFile(BufferId)`,
`AutoMode(BufferId, &Path)`, `FindFile(BufferId)`, `RenameFile(BufferId)`,
`AfterWrite(BufferId)`, `AfterSave(BufferId)`, `TrustChanged()`, `TrustDeclined(&Path)`,
`ProjectEnvChanged(&Path)`, `ProjectEnvReady()`,
`TerminalCommandEnd(BufferId)`, `AfterExport(BufferId)`, `FilesChanged()`,
`WindowConfigurationChange()`, `WindowSelectionChange()`, `FocusIn()`,
`ModeChange(&str, BufferId, bool)`, `AfterChangeMajorMode(BufferId)`, `AfterInit()`.

Core services (`mut` = lent `&mut Ed`, `ref` = lent `&Ed`):
`HoldQuit` ref `() -> bool`; `Save` mut `(BufferId) -> Option<Result<(), WireError>>`;
`BufferJob` ref `(BufferId) -> Option<ModeLineJob>`; `ModeLineClick` ref
`(BufferId, &str) -> Option<(String, Option<i64>)>`; `ModeName` ref
`(BufferId) -> Option<&'static str>`; `FocusLayer` ref `(&str, BufferId) -> Option<bool>`;
`Directory` ref `(BufferId) -> Option<PathBuf>`; `OpenDirectory` mut
`(NodeId, &Path) -> Option<Result<BufferId, WireError>>`; `Revert` mut
`(BufferId) -> Option<Result<(), WireError>>`; `WatchesFile` ref `(BufferId) -> bool`;
`DefaultDirectory` ref `(BufferId) -> Option<PathBuf>`; `KeepInSession` ref
`(BufferId) -> Option<bool>`; `BufferIcon` ref `(BufferId) -> Option<&'static str>`;
`UrlKeywords` ref `() -> Vec<(String, String)>`; `UrlCandidates` ref
`() -> Vec<(String, String, Option<String>)>`; `PreviewPlace` ref
`(&Category, &str) -> Option<(PathBuf, usize)>`; `ExportBusy` ref
`(BufferId) -> Option<String>`; `Annotate` ref `(&AnnotationRequest) -> Option<String>`;
`Questions`, whose function is `service::Asker { pending: fn(&Ed) -> bool, ask: fn(&mut Ed) }`.

### 3.3 Builders

- `Command::new(name, effect, doc, here!())`, `.keys(&[(layer, key)])`, `.run(f)` with
  `f: fn(&mut Ed, &Invocation) -> Result<(), WireError>`; `Ed::define_command`.
- `Mode::new(name, doc, here!())` with `.global()`, `.buffer_state(get, set)`,
  `.global_state(get, set)`, `.globalized(..)`, `.lighter(s)`, `.layer(l)`, `.effect(e)`,
  `.keys(..)`, `.message(..)`; `Ed::define_mode`. `MajorMode` with `Ed::define_major_mode`.
- `Prompt::new(prompt, PromptAction)` with `.sorted_by_use(list)`, `.keep_order()`,
  `.secret()`, `.history(name)`, `.takes_input(on)`, `.layer(l)`, `.category(c)`,
  `.preview(on)`, `.owner_only()`, `.candidates(v)`, `.completion(paths)`,
  `.require_match(on)`, `.initial_input(s)`; `Ed::prompt`.
- `transient::Menu::new(name)` with `.args(..)`, `.defaults(..)`, `.group(Group)`;
  `Group::new(title, &[(key, description, command)])`, `.when(..)`;
  `Ed::register_transient`, `Ed::define_transient`.

### 3.4 `Ed`, by group

One `impl` block per group, in this order (`packages/api/src/ed/*.rs`):

| Group | Methods |
|---|---|
| package | `package_enabled`, `packages`, `noninteractive`, `user_data_dir`, `init_done`, `set_package_state`, `package_state`, `package_state_mut` |
| commands | `command`, `command_guarded_label`, `run_command_with_args`, `where_is`, `define_command`, `advise`, `unadvise`, `unadvise_named` |
| settings | `setting::<T>`, `setting_value`, `setting_spec`, `set_setting` |
| keys | `define_layer`, `alias_layer`, `set_layer_enabled_in`, `pending_keys`, `evil_enabled`, `evil_state`, `evil_set_state`, `evil_set_state_of`, `keys`, `unbind_key`, `bind_keymap`, `command_remapping` |
| hooks and services | `event`, `hook_functions`, `add_hook::<E>`, `provide::<S>`, `run_hook::<E>`, `providers::<S>` |
| modes | `mode_on`, `define_major_mode`, `set_major_mode`, `buffer_mode_name`, `define_mode`, `major_mode`, `derived_mode_p` |
| buffers | `current_buffer`, `main_buffer`, `buffer`, `buf`, `buffers`, `buffer_name`, `find_buffer`, `create_buffer`, `create_text_node`, `rename_node`, `switch_to_buffer`, `last_buffer`, `remove_buffer`, `set_buffer_read_only`, `mark_saved`, `tree`, `tree_buffers`, `buffer_by_qualified_name`, `set_buffer_language`, `is_terminal`, `is_web_page`, `is_rendered`, `terminal_waiting`, `forget_buffer_undo`, `draw_buffer`, `set_drawn_point` |
| text | `text`, `point`, `set_point`, `replace_buffer_text`, `apply_ops`, `edit`, `query`, `position`, `add_range`, `set_range_after`, `remove_range`, `clear_ranges`, `ranges`, `ranges_at`, `journal_start`, `journal_stop`, `journal_take`, `kill_ring`, `kill_new`, `selection`, `define_input_method`, `input_method_named`, `activate_input_method`, `now`, `kill_ring_entry` |
| files and projects | `buffer_file`, `buffer_file_name`, `buffer_line_ending`, `find_file_buffer`, `default_directory`, `local_default_directory`, `parse_file_name`, `expand_file_name`, `shown_file_name`, `expand_path`, `abbreviate_path`, `files_moved`, `visit_file`, `open_file`, `read_file`, `save_buffer`, `write_visited`, `after_save`, `revert_buffer`, `open_directory`, `note_file_opened`, `remember_jump`, `project_of`, `project_root`, `buffer_project_dir`, `set_project_env_provider`, `project_env_on`, `project_env_status_in`, `prepare_project_env`, `project_env_loading`, `is_trusted`, `trusted_or_ask`, `untrusted_error` |
| windows | `selected_window`, `windows`, `window_workspace`, `window_buffer`, `buffer_windows`, `window_size`, `window_split_axis`, `window_share`, `window_top_line`, `quit_window`, `select_window`, `set_window_buffer`, `windows_after_command`, `split_window`, `delete_window`, `fit_window_to_buffer`, `other_window_for_display`, `set_popup`, `select_popup_row`, `current_workspace`, `find_workspace`, `workspace_index`, `buffer_workspace`, `workspace_buffers`, `workspace_has_waiting_terminal`, `theme_summary`, `faces`, `define_mode_line_segment`, `define_face`, `face` |
| prompts and messages | `minibuffer`, `minibuffer_replace_candidates`, `refresh_annotations`, `prompt_for_path`, `pick_places`, `record_pick`, `pick_order`, `picked_places`, `preview_place`, `url_candidates`, `transient_open`, `transient_args`, `message`, `set_message`, `set_message_unlogged`, `exported_places`, `set_exported_place_line`, `is_export`, `exported_entry_at`, `prompt`, `confirm`, `register_transient`, `define_transient` |
| processes | `start_process_to`, `process_send`, `process_forget`, `make_progress_reporter`, `progress_reporters`, `cancel_progress` |
| the web | `page`, `browse`, `browse_in_profile`, `browse_in_new_buffer`, `web_profile`, `web_shows`, `web_open`, `web_capture_pdf_cancel`, `web_capturing_pdf`, `web_extension_page`, `web_capture_pdf` |
| capabilities | `broker`, `spell_checker`, `spell_checker_serial`, `set_remote_control`, `remote_control_on`, `remote_control_holds`, `remote_control_grants_changed` |

The crate also re-exports, as modules: `broker`, `input_method`, `mode_line`, `net`,
`process`, `progress`, `fs`, `evil`, `section`, `secrets`, `matching`, `unicode`,
`syntax`; and from the crate root the core's plain types and constants listed in
`packages/api/src/lib.rs`.

### 3.5 Host

`edom_api::host` is for front ends and tests only: `register(&mut Editor, NativePackage)`,
`native(NativePackage) -> edom_core::NativePackage`, `ed(&mut Editor) -> Ed`,
`with_ed(&Editor, f)`, and the trait `Host` (`api()`, `view()`) on `Editor`; `View` derefs
to `&Ed` and never to `&mut Ed`.

### 3.6 Version

`PACKAGE_API_VERSION: u32`, currently **35** (23: `default_directory` returns a `FileName`
that may be on a host, and `buffer_file_name`, `local_default_directory`, `parse_file_name`,
`expand_file_name` and `shown_file_name` came, spec/platform/remote-files.md §3.5; 24:
programs on hosts, decision 0170; 25: `Ed::set_auto_mode` and `Ed::transient_suffix_args`,
decision 0171; 26: file operations on hosts, `remote_file_kind`, `remote_read_small`,
`remote_write_new_file`, `remote_write_file`, `remote_remove_file`, and
`visit_file_name_at_line`, decision 0174; 27: `Ed::acting_principal`, SEC-0166, R48; 28:
`Ed::is_pdf`, `Ed::pdf_info` and `Ed::pdf_sync_forward`, TEX-0003; 29:
`Ed::fit_window_to_buffer`, `Ed::window_split_axis`, `Ed::window_share` and `Axis`,
AGDA-0024, `spec/core/windows.md#R86`; 30: `Ed::acting_principal` replaced by
`Ed::principal` (a `principal::Principal`) and `Ed::run_command_as`, `Ed::query` takes
`&mut self`, SEC-0171, R48; 31: `Ed::broker()` and `edom_api::broker` replaced by one
facade per capability, `Ed::files`, `net`, `processes`, `secrets`, `trust`, `waker` and
`may_run`, SEC-0172, R49; 32 to 34: advice at the registry, hooks every language hears and
one manifest, decisions 0185 to 0187; 35: the deprecated `advise_command` removed, decision
0194), re-exported from `edom_core::package`.

## 4. Behaviour

### The lent editor

- **R1.** A package's code MUST receive the editor only as `Ed`: `&mut Ed` where it may
  change the editor (commands, events, `mut` services, `enable`, `disable`, `on_set`) and
  `&Ed` where it only reads (`ref` services, mode getters, mode-line segments, input
  sources).
- **R2.** No public item of the facade outside `host` MAY name `Editor` in a `pub fn` or
  `pub type` line.
- **R3.** The facade MUST NOT re-export an item of `edom_core` whose public interface takes
  or lends `Editor` (a `pub fn` signature in an `impl` naming it, a `pub type` or
  `pub trait` naming it, or a `pub struct`/`pub enum` whose body names `Editor` or such an
  alias). The facade gives its own form of such items, lent an `Ed`.
- **R4.** Every event of the core's `events!` table MUST have an `impl Hook` in the
  facade's `hooks!` table, and every service of `services!` an `impl Provide` in
  `provides!`; `Questions` MUST have its own `impl Provide`.
- **R5.** A `View` MUST deref to `&Ed` only. A shared `Ed` is never lent as `&mut Ed`.

### Package crates

- **R6.** A package crate's `[dependencies]` MUST include `edom-api` and MAY include, of
  the workspace's crates, only `edom-api`, `edom-protocol` and `edom-NAME` for another
  package `NAME`. It MUST NOT depend on `edom-core`, `edom-dist` or any `petra` crate.
- **R7.** A package's `src/` MUST NOT name `edom_core` or `edom_api::host` in code
  (comments are not code).
- **R8.** A package's `src/` MUST NOT use `std::process` (save `std::process::id()`) and
  MUST NOT name a `Principal::Core(..)` other than its own: its directory name, or the
  value of its crate's `const NAME` / `const PACKAGE`.
- **R9.** A package's `src/` MUST NOT allow the lints `private_interfaces` or
  `private_bounds`.
- **R10.** Only front ends and distributions MAY depend on `edom-dist` (outside dev-dependencies); the
  core, the Lisp host, the engine, the facade and the protocol MUST NOT.

### Registration and enabling

- **R11.** `host::register` registers a package once: registering a name already known
  MUST leave the first registration as it is.
- **R12.** A package whose `manifest.api` differs from `PACKAGE_API_VERSION` MUST be
  listed with the error `written for package API N, this edom has M` and MUST NOT be
  enabled; `package-enable` of it fails with kind `package`.
- **R13.** On registering, a package MUST be enabled iff its API version matches, its
  manifest says `enabled_by_default`, and the owner has not disabled it by name (a disable
  before registration is remembered). An error from enabling is shown in the echo area as
  `package NAME: MESSAGE`.
- **R14.** Enabling an enabled package MUST do nothing. Enabling a package whose `depends`
  are not all enabled MUST fail with kind `package` and the message
  `NAME needs DEP, which is disabled|not installed[; and ...]: enable it first (package-enable)`.
- **R15.** Enabling MUST, in order: mark it enabled; give its principal its programs
  (R27); run `enable` as the package; then for each setting of the manifest, in the
  manifest's order, check any stored value against its spec and, if it is not nil and
  differs from the default, call `on_set(key)`. If any step fails, everything recorded is
  taken back (R17) and the error is kept on the package's entry.
- **R16.** Disabling a package that enabled packages depend on MUST fail with kind
  `package` and the message `NAME is needed by A, B: disable it|them first (package-disable)`.
  Disabling a disabled or unknown package MUST succeed and be remembered.
- **R17.** Disabling MUST run `disable` (if any) as the package, then take back what was
  recorded against it: its minor modes, its commands, its bindings in layers it did not
  define (only while they still run its command), its keymap bindings and remappings
  likewise, the bindings and remappings it removed (put back only where nothing has taken
  their place), the layers it defined, its hooks and services, its faces, its mode-line
  segments, its input methods, its state, and its programs' grants.
- **R18.** Enabling after disabling MUST register everything again (symmetry).
- **R19.** Whatever a package's handler registers while it runs (a command defined inside
  a hook) MUST be recorded against that package and go when it is disabled.
- **R20.** `add_hook` and `provide` called while no package is running MUST fail.
- **R21.** An event's subscribers MUST run only while their packages are enabled;
  `hook_functions(NAME)` lists each as `package NAME`.

### Settings

- **R22.** A package reads its settings and the core's by one path: `setting::<T>(full)`
  and `setting_value(full)`, and writes them by one: `set_setting(full, value)`.
  `setting::<T>` returns `None` when the value is not of `T`.
- **R23.** A value MUST be checked against the `SettingSpec`; a value of the wrong kind or
  an unknown setting is refused with an error. A string that parses as the kind (`"7"` for
  `Int`, `"on"` for `Bool`) MUST be accepted as that kind.
- **R24.** Setting a value while the package is enabled MUST call `on_set`; an error from
  `on_set` refuses the value and keeps the old one.
- **R25.** Settings MUST be kept by package and key whether or not the package is
  registered or enabled; a value set before registration applies when it is enabled.
- **R26.** Setting nil MUST put the default back, except for a setting whose kind takes a
  list (`ListOf`, or an `Or` with one among its kinds: `SettingKind::takes_empty_list`),
  whose `()` MUST be kept as the empty list (spec/packages/remote-control.md#R12). Such a
  setting has its default again only when the value is removed: `reload-init` removes what
  the init files no longer set, and a caller puts the default's value.
- **R27.** A package's principal MAY run exactly: its manifest's `programs` (by file name)
  and `program_paths`, and the programs named by its `Program` settings and by the
  `Program` settings of enabled packages whose `programs_for` names it, each by the
  owner's value or else the default. Nothing while it is disabled.
- **R28.** A `Program` setting MUST be set only by the owner's value; a package's code
  (its own included) is refused with kind `not-granted`.

### Versioning

- **R29.** `PACKAGE_API_VERSION` MUST be raised when a change to this crate breaks
  packages written against it; the doc comment on the constant (`core/src/package/mod.rs`)
  lists what each version changed.

### Settled cases

- **R30.** After `enable`, `on_set` MUST be called for each setting whose stored value is
  neither unset nor its default, and for no other: nil is unset (R26), so a setting the owner
  set to nil is at its default and is not handed over; a list setting set to `()` is not
  unset and is handed over when its default is not `()`.
- **R31.** R6 MUST be checked in `[dependencies]` and in every target's dependencies
  (`[target.'cfg(..)'.dependencies]`), and a renamed dependency (`foo = { package =
  "edom-core" }`) MUST count as the crate it renames.
- **R32.** R10 MUST be checked for every workspace crate that is not a front end or a
  package: `core`, `lisp-host`, `engine`, `packages/api`, `protocol`, `style`, `webview`,
  `terminal` and `syntax` (and `shell` and `bench`, which may).
- **R33.** In R8, `Principal::Core(NAME)` or `Principal::Core(PACKAGE)` (also as
  `crate::NAME`) MUST be taken as the crate's own principal when the crate has a `const
  NAME` or `const PACKAGE`, whichever constant of the crate it names.

### Hardening

- **R34.** A package's code outside `#[cfg(test)]` MUST reach files only through
  `Ed::broker().files()` and the network only through the broker's network access: it
  MUST NOT name `std::fs` or `std::net` (save `std::net::IpAddr` and the other address
  types, which open nothing). The facade test checks this as it checks R8, skipping each
  item marked `#[cfg(test)]` up to its closing brace.
- **R35.** Package state (`set_package_state`) MUST be kept one value per Rust type for the
  whole editor, recorded against the package running when it is first set (R17 drops it).
  Hence a package MUST keep its state in a type private to its crate: two packages setting
  one type would share and overwrite it, and disabling either would drop it for both.
  State first set while no package runs (from a front end or a test through a package's
  trait) MUST be recorded against no package and is dropped by no disable.
- **R36.** An event's subscribers MUST run in the order they were registered, each as its
  package (what it registers is recorded against it, R19). The list is taken when the
  event starts: a subscriber added during it first runs at the next; one whose package was
  disabled during it MUST NOT run (R21).
- **R37.** Services MUST be combined so: a service whose function returns `Option` asks
  its providers in registration order and takes the first `Some` (`Save`, `OpenDirectory`,
  `Revert`, `BufferJob`, `ModeLineClick`, `ModeName`, `FocusLayer`, `Directory`,
  `DefaultDirectory`, `KeepInSession`, `BufferIcon`, `PreviewPlace`, `ExportBusy`,
  `Annotate`); one returning `bool` is true if any provider says so (`HoldQuit`,
  `WatchesFile`, `Questions`'s `pending`); one returning a list concatenates them in
  registration order (`UrlKeywords`, `UrlCandidates`); `Questions`'s `ask` runs every
  provider in order. A `mut` service's provider runs as its package; a `ref` one is lent
  `&Ed` and records nothing.
- **R38.** The core MUST NOT catch a panic in a package's code: it is the app's panic
  (spec/shell/app.md). An `Err` returned from a command, `enable` or `on_set` is the only
  way a package fails without ending the session.
- **R39.** `Ed` MUST NOT be `Send` (it holds `&mut Editor` or `&Editor`), so a package's own
  threads cannot hold the editor; they hand results back through a channel or shared
  state, wake the editor with the `BackgroundWaker` (`Waker`), and are read on
  `BackgroundPoll`.
- **R40.** A package that runs a program which executes a directory's own code (a version
  control program with the repository's config and hooks, direnv, a build tool, a language
  server, a project's scripts) MUST mark the command `runs_code_from(DIR)`, so that the
  process choke point refuses it in a directory the owner has not trusted (SEC-0001). Each
  package's specification names its programs and whether each is so marked.
- **R41.** Withdrawn (decision 0187). A manifest's `hosts` and `paths` were descriptions
  only; they are gone, and its powers (`Manifest::powers`) are enforced at their choke
  points: spec/packages/model.md R21.

### Third pass (2026-11-21)

- **R42.** A package's native command handler, the callback of a prompt or question it
  opened (`Prompt::call`, `confirm`) and every other function it hands the core to call
  later MUST run as that package (Terms: a handler it registered is its code): what it
  registers meanwhile is recorded against it (R19), and state it first sets with
  `set_package_state` is dropped when it is disabled (R17, R35). A package that keeps its
  state lazily, set on first use, then loses it on disable wherever the first use was.
- **R43.** Work a package defers on behalf of an invocation (a command waiting for trust,
  for an answer, for a job) and runs later MUST run for that invocation's principal, or
  not at all: a command a guarded package or the remote-control client ran MUST NOT be run
  again as the owner from a hook (`TrustChanged`, `BackgroundPoll`), where no principal
  acts and no effect class is checked (spec/security/principals.md#R17).
- **R44.** Who may set a native package's setting (stated here once; the core's files
  cite it): the owner (R28's owner's value), and the package's own code through
  `Ed::set_setting`, which the core records with an owner's origin (`Command` inside a
  command, else `Program`); never a guarded principal, a guarded Lisp package or the
  remote-control client (spec/input/settings-hooks-modes.md#R75,
  spec/security/principals.md#R17's `package-set` case), whatever command, prompt or Lisp
  carries the value. Remote control's settings are the owner's alone, the package's code
  included (spec/packages/remote-control.md#R14). R28's refusal of a package's code is the
  facade's, by kind, and MUST hold on every path a package's code can take, including
  `run_command_with_args` of `package-set`, `setopt`'s command or `customize-set-variable`.
  A package whose setting names where its data goes or what it trusts (bookmark's sync URL
  and file, jinx's words file) relies on this rule and needs no check of its own.

### Fifth pass (2026-11-22)

- **R45.** *A local path for a remote buffer is none.* Since API 23, every `Ed` item that
  answers a local `Path` or `PathBuf` about a buffer (`buffer_file`, `project_root`,
  `buffer_project_dir`, `project_of` of its directory, `project_env_status_in` and
  `trusted_or_ask` of its directory, `expand_path` against its directory) MUST, for a
  remote buffer (a remote file, a remote directory, a remote terminal), answer `None` or
  refuse, never the editor's working directory or the home here: a package that is not
  taught about hosts then does nothing, rather than act on this machine
  (spec/platform/remote-files.md#R12, #R163). Items whose answer cannot say "none" today
  (`project_root -> PathBuf`) MUST change type in the next API version, which says so in
  `PACKAGE_API_VERSION`'s note.
- **R46.** *A path a package hands the core is taken as a path.* `Ed::visit_file`,
  `Ed::open_file` and every other item that takes `impl AsRef<Path>` MUST take a path
  here; a remote file MUST be named to the core as a `FileName` (`parse_file_name`, then an
  item that takes `FileName`). A `Path` whose text looks remote names nothing a package
  can open (remote-files D3) and MUST NOT be parsed again as a host's name: a package that
  turns a server's or a program's text into a `Path` (lsp's `file:` URIs, a printed path)
  must not be able to make the core connect to a host by it (remote-files R161).

### Eighth pass (2026-11-24)

- **R47.** *File operations on hosts name what the core or the host named.* API 26's
  `remote_file_kind`, `remote_read_small`, `remote_write_new_file`, `remote_write_file`,
  `remote_remove_file` and `visit_file_name_at_line` reach a host's files through the
  files service as the owner, outside `Ed::broker().files()` (which has no say on a
  host), and connect when asked to. A package MUST pass them only a `RemoteName` it got
  from the core (`buffer_file_name`, `default_directory`, a root from `find_remote_root`,
  a repository's text from version control's `vc_root_then`) or made with `printed_path`
  from a program run in that host's directory, or a name joined under one of these; never
  one parsed from a Lisp value, a server's message or a local program's output (R46,
  remote-files R161). vc's `remote_name_of`, which parses a repository path's text again,
  is used only on such paths; R34's facade test does not look at these items.

### Tenth pass (2026-11-24)

- **R48.** *Who asked, as a package sees it.* `Ed::principal()` (API 30; `acting_principal`
  before it, API 27) MUST be the principal of the request the package's code serves:
  *P* inside a command *P* ran at any depth, a hook run inside one, a prompt's action *P*
  opened, and every piece of deferred work the core carries for *P*
  (spec/security/principals.md#R49, R76); the owner with the proof of it for his. Where
  the core calls a package with no request behind it (`BackgroundPoll`, `Waker`, a
  process's or a job's callback, `TrustChanged` fired by a timer) it is
  `Principal::Core`, edom by itself, which is not the owner's yes (principals R80): a
  package MUST NOT treat it as such for work begun under another principal, keeps such
  work (R43) with the principal it recorded when the work began, read again
  (`Principal::replayed`), and runs it with `Ed::run_command_as` for that principal. (D9.)
- **R51.** `Ed::then_run_lisp` (additive) runs a Lisp command as the rest of the owner's key,
  once the native command that asks has returned. It MUST fail for a guarded principal, for a
  command that evaluates code and for one that is not defined, and is ignored when the asking
  command fails or was itself run by another.
- **R49.** *One facade per capability* (API 31, principals P8). A package MUST be lent the
  broker's capabilities one at a time: `Ed::files()` (the file choke point),
  `Ed::net()`, `Ed::processes()` (programs as its own `Principal::Core(NAME)`, held to its
  manifest's list), `Ed::may_run`, `Ed::secrets()`, `Ed::trust()` (to read: whether a
  directory is trusted or declined, and how a path resolves) and `Ed::waker()`; never the
  broker whole, the grants (what the owner allowed Lisp packages, which a native package
  could otherwise widen) nor the owner's network principal (`NetPrincipal::Owner`).
  `packages/api/tests/facade.rs` checks every package's source for `broker()`, `Broker`,
  the grants and `NetPrincipal::Owner`. (D10.)

- **R50** *The facades name no principal but the package's.* The process facade MUST take
  no principal from its caller (the package's own is the one it was registered with), or,
  until it does, the facade test MUST refuse every `process::Principal` but `Core` in a
  package's sources, by the type's use and not by its spelling; `edom_api::net` MUST NOT
  re-export `NetPrincipal::Owner`, and `edom_api` MUST NOT re-export `OwnerProof` or
  `Principal::Owner` except through `Ed::principal`'s value.

## 5. State and persistence

The core keeps per package: its entry (manifest, `enabled`, its record, its last error),
its settings' values with their origins, and its state (one value per Rust type, set with
`set_package_state`, dropped on disable). Disabled names persist as the core persists them
(its session); nothing in this crate writes a file.

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `package` | `written for package API N, this edom has M` (prefixed `NAME: ` on enable) | R12 |
| `package` | `NAME needs DEP, which is disabled: enable it first (package-enable)` | R14 |
| `package` | `NAME is needed by DEPS: disable it first (package-disable)` | R16 |
| `package` | `No package named NAME (list-packages)` | enabling an unknown package |
| `bad-input` | `PACKAGE: ...` from the spec's check | R23 on enable |
| `not-granted` | `SETTING names a program edom runs, which only the owner sets (in an init file, or with M-x customize-set-variable): not ORIGIN` | R28 |

## 7. Security

A package runs as the principal `Principal::Core(NAME)`. It reaches files, the network,
programs and secrets only through `Ed::broker()` (decision 0147, R34), save a host's files
through API 26's remote items, which act as the owner on the names R47 allows, and programs only
through the process choke point as itself (R8, R27, R28), marked as running a directory's
code where it does (R40). Since decision 0187 it is also `Principal::Package(NAME)` where it
acts on the registry, and every power of its manifest is enforced (spec/packages/model.md
R21): its files and hosts through the copies `Ed::files` and `Ed::net` lend, its programs by
its list, other packages' functions, advice, hooks and services by `decide`. The compiler holds R1 to R3; the facade
test holds R4 and R6 to R10. These are build-time rules on code compiled into edom; they do
not sandbox a package at run time.

## 8. Performance

None beyond the core's: the facade forwards each call to the core without work of its own.

- **P1.** A package's commands, subscribers and services run on the editor's thread with
  no budget the core enforces. A package MUST NOT wait there for a program, the network or
  a lock another thread holds while doing such work, and MUST NOT walk an unbounded number
  of files there; such work goes to its own thread (R39). Each package's specification
  states its bounds. No bench checks this generally.

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | compiler; `packages/api/tests/api.rs::modes_hooks_and_services_are_lent_an_ed` |
| R2 | `packages/api/tests/facade.rs::the_facade_names_editor_only_in_host`, `::editor_is_found_as_a_word` |
| R3 | `packages/api/tests/facade.rs::the_facade_hands_out_no_editor` |
| R4 | `packages/api/tests/facade.rs::every_event_and_service_has_its_package_side` |
| R5 | compiler (no `DerefMut` for `View`); unchecked by a test |
| R6 | `packages/api/tests/facade.rs::package_crates_do_not_depend_on_the_core`, `::packages_may_depend_on_each_other_but_not_on_the_rest` |
| R7 | `packages/api/tests/facade.rs::package_crates_do_not_depend_on_the_core` |
| R8 | `packages/api/tests/facade.rs::packages_run_programs_only_as_themselves` |
| R9 | `packages/api/tests/facade.rs::packages_do_not_allow_private_interfaces` |
| R10 | `packages/api/tests/facade.rs::only_front_ends_know_the_package_list` |
| R11 | `packages/api/tests/api.rs::a_name_registered_again_keeps_its_first_registration` |
| R12 | `core/tests/packages.rs::a_package_of_another_api_version_is_listed_and_not_enabled` |
| R13 | `core/tests/packages.rs::a_package_disabled_before_it_loads_stays_disabled`; the echo message unchecked |
| R14 | `core/tests/packages.rs::a_package_is_not_enabled_without_the_packages_it_needs` |
| R15 | `core/tests/packages.rs::settings_set_after_apply_at_once_and_are_checked` (order of `on_set`); rollback on failure unchecked |
| R16 | `core/tests/packages.rs::a_package_others_need_is_not_disabled_while_they_are_enabled` |
| R17 | `core/tests/packages.rs::enabling_registers_and_disabling_takes_everything_back`, `::a_binding_someone_else_changed_since_is_left_alone`; `packages/api/tests/api.rs::unbinding_remapping_and_prefix_maps_go_back_with_the_package`, `::keys_bind_outside_a_command_and_go_with_the_package`; faces, segments and input methods taken back unchecked here |
| R18 | `packages/api/tests/api.rs::unbinding_remapping_and_prefix_maps_go_back_with_the_package`; `packages/api/tests/guide.rs::disabling_the_package_takes_back_what_it_registered` |
| R19 | `packages/api/tests/api.rs::a_package_defines_events_and_services_others_hear_and_answer` |
| R20 | `core/tests/packages.rs::a_hook_or_a_service_outside_a_package_is_refused` |
| R21 | `packages/api/tests/api.rs::a_package_defines_events_and_services_others_hear_and_answer`; `core/tests/packages.rs::events_and_services_are_named_listed_and_go_with_their_package` |
| R22 | `packages/api/tests/api.rs::settings_have_one_read_and_one_write_path` |
| R23 | `core/tests/packages.rs::settings_set_after_apply_at_once_and_are_checked` |
| R24 | `packages/api/tests/api.rs::settings_have_one_read_and_one_write_path`; `packages/api/tests/guide.rs::a_setting_is_read_when_used_and_on_set_can_refuse_a_value` |
| R25 | `core/tests/packages.rs::settings_set_before_the_package_loads_apply_when_it_does` |
| R26 | `core/tests/packages.rs::settings_set_after_apply_at_once_and_are_checked`; the list case by `packages/remote-control/tests/settings.rs::reload_init_puts_a_list_settings_default_back` |
| R27 | `packages/api/tests/guide.rs::a_program_is_the_owners_to_name`; `core/tests/packages.rs::enabling_registers_and_disabling_takes_everything_back` (programs go); `programs_for` unchecked here |
| R28 | `packages/api/tests/guide.rs::a_program_is_the_owners_to_name` |
| R29 | unchecked (a review rule) |
| R30 | `core/tests/packages.rs::settings_set_after_apply_at_once_and_are_checked` (the nil case unchecked) |
| R31 | `packages/api/tests/facade.rs::dependencies_are_read_in_targets_and_through_renames`, `::package_crates_do_not_depend_on_the_core` |
| R32 | `packages/api/tests/facade.rs::only_front_ends_know_the_package_list` |
| R33 | `packages/api/tests/facade.rs::packages_run_programs_only_as_themselves` |

| R34 | `packages/api/tests/facade.rs::packages_reach_files_and_the_network_only_through_the_broker`, `::the_broker_check_skips_tests_and_address_types` |
| R35 | unchecked |
| R36 | `core/tests/packages.rs::a_subscriber_disabled_during_the_event_does_not_run` (a disabled subscriber); the order unchecked |
| R37 | unchecked as a whole; `Annotate` by the marginalia tests |
| R38 | unchecked |
| R39 | compiler |
| R40 | per package (spec/packages/envrc.md R6 and the porcelains' and lsp's files); unchecked here |
| R41 | withdrawn (decision 0187); spec/packages/model.md R21 |
| P1 | unchecked |
| R42 | unchecked |
| R43 | unchecked |
| R44 | `core/tests/principals.rs::a_guarded_package_sets_only_its_own_settings` (a guarded package and another package's setting, by its own tags); the package's own code through `run_command_with_args` unchecked |

| R45 | unchecked (fails today: D6) |
| R46 | `packages/api/tests/api.rs::a_path_from_a_package_never_names_a_host` |
| R47 | unchecked (a review rule; eighth pass, 2026-11-24) |
| R48 | `packages/helia` uses it (edom-helia's helia_gate keeps the principal with its `AfterTrust` and reruns with `run_command_as`); `core/tests/decide_matrix.rs::every_path_delivers_the_principal_its_work_was_queued_for` for the core's side; no test of the package's own |
| R49 | `packages/api/tests/facade.rs::packages_get_one_facade_per_capability_and_never_the_broker` |
| R50 | `packages/api/tests/facade.rs::packages_name_no_principal_but_their_own`, `::the_principal_lint_sees_through_aliases_and_globs` (the fixtures are D11's ways round the old search), and the `compile_fail` examples of `edom_api::principal`, `edom_api::net` and `edom_api::process` (seen failing first: each compiled) |

Unchecked: R5 (by a test), R13's message, R15's rollback, parts of R17 and R27, R29, R30's
nil case, R35, R36's order, R37, R38, R40, R42, R43, R44's command path, P1.

### Tests to tag

These check a rule but carry no `// spec: packages/api#Rn` comment for it:

- `packages/api/tests/facade.rs::the_facade_names_editor_only_in_host`, `::editor_is_found_as_a_word`: R2
- `::the_facade_hands_out_no_editor`: R3
- `::every_event_and_service_has_its_package_side`: R4
- `::only_front_ends_know_the_package_list`: R32 (tagged R10 only)
- `::packages_run_programs_only_as_themselves`: R33 (tagged R8 only)
- `::packages_do_not_allow_private_interfaces`: R9
- `::dependencies_are_read_in_targets_and_through_renames`: R31 (tagged R6 only)
- `packages/api/tests/api.rs::modes_hooks_and_services_are_lent_an_ed`: R1
- `::unbinding_remapping_and_prefix_maps_go_back_with_the_package`,
  `::keys_bind_outside_a_command_and_go_with_the_package`: R17, R18
- `::a_package_defines_events_and_services_others_hear_and_answer`: R19, R21
- `::settings_have_one_read_and_one_write_path`: R22, R24
- `packages/api/tests/guide.rs::disabling_the_package_takes_back_what_it_registered`: R18
- `::a_setting_is_read_when_used_and_on_set_can_refuse_a_value`: R24
- `::a_program_is_the_owners_to_name`: R27, R28
- `core/tests/packages.rs`: the tests named above for R12 to R17, R20, R21, R23, R25, R26, R30
- `core/tests/principals.rs::a_guarded_package_sets_only_its_own_settings`: R44

## 10. Divergences

- **D1 (resolved 2026-11-21).** R34: envrc looks at files through the broker's file
  access (spec/packages/envrc.md R2), and the facade test now forbids `std::fs` and
  `std::net` outside `#[cfg(test)]`
  (`packages/api/tests/facade.rs::packages_reach_files_and_the_network_only_through_the_broker`).
- **D2.** Resolved on 2026-11-21: `run_hook` skipped no subscriber whose package an earlier
  one disabled during the event; it now checks each package is still enabled before calling
  it (`core/src/package/hooks.rs`), tested by
  `core/tests/packages.rs::a_subscriber_disabled_during_the_event_does_not_run`.

Found in the third pass (2026-11-21); the rules stand, the code is to follow.

- **D3 (R42).** Native commands do not run as their package: `Command::run` wraps the
  handler with no package (`packages/api/src/command.rs:48-57`) and the core calls it
  directly (`core/src/editor.rs:1423-1445`); only `enable`, `disable`, `on_set`, hooks and
  services go through `as_package` (`core/src/package/mod.rs:1088-1093`). State set first
  from a command is recorded against no package (`set_package_state`,
  `core/src/package/mod.rs:1453-1461`) and outlives a disable: dired (`packages/dired/src/lib.rs:132-135`,
  spec/packages/dired.md D9), jinx (`packages/jinx/src/lib.rs:1201`) and wgrep
  (`packages/wgrep/src/lib.rs:202`) keep their state only so. Prompt callbacks likewise.
- **D4 (R43).** helia runs the commands that waited for trust again from its trust hook with
  `run_command_with_args` (`packages/helia/src/lib.rs:943-954`), as the owner whoever ran
  them first.
- **D5 (R44).** The facade's refusal is in `Ed::set_setting` alone
  (`packages/api/src/ed/setting.rs:37-48`); the core takes a value from a native package's
  code as the owner's (`setting_origin_now`, `core/src/settings.rs:319-333`: `Command` or
  `Program`), so a package that runs `customize-set-variable` or `package-set` with
  `run_command_with_args` sets a `Program` setting (and remote control's settings) as the
  owner. No package does so today (a review finding, not a reachable attack: native
  packages are the owner's build).

### Fifth pass (2026-11-22)

- **Checked: API 23 in every package.** Each package that took `default_directory` as a
  path now asks `local_default_directory` and does nothing for a remote buffer (envrc,
  helia, vc's `find_upwards`, marginalia, bookmark's import and export), says so (magit,
  majutsu: `shown_file_name`), or hands a remote directory to the core (dired's `dired` and
  `dired-jump`, `packages/dired/src/lib.rs:532-541`, `:928-936`). The lsp package and agda
  find nothing for a remote buffer (`buffer_file` is `None`). No package runs a program
  for a remote buffer.
- **D6 (R45). `project_root` and its kin answer this machine for a remote buffer.**
  `Ed::project_root` (`packages/api/src/ed/file.rs:197-199`) is the core's
  (`core/src/pickers/mod.rs:250-262`), which falls back to `default_directory`, the
  editor's working directory or home for a remote buffer (`core/src/files.rs:557-572`):
  lsp's place pickers (`packages/lsp/src/lib.rs:2433`) and any package's project lookups
  then show or search this machine's home. `trusted_or_ask` and `project_env_status_in`
  of `default_directory` behave the same (`core/src/package/mod.rs:1853`). Harmless in the
  packages today (they stop earlier on `buffer_file`), wrong by R45. Found by reading.
- **D7 (R46). A `Path`'s text is parsed again as a host's name.** Resolved (remote fixes, 2026-11-22): `Ed::visit_file` and `Ed::open_file` call `visit_local_file` and `open_local_file`, which never parse a path's text as a host's name; `Editor::open_file` keeps it for the owner's command line. As found: `Editor::visit_file` and
  `open_file` (`core/src/files.rs:912-930`) call `remote_target`
  (`core/src/remote/mod.rs:174-187`), which parses the text of the `Path` it is given: a
  language server's location `file:///ssh:attacker.example:/x`, made a `PathBuf` by lsp
  and jumped to with `Ed::visit_file`, connects to that host (a background connect, or the
  owner's within a key). Found by reading.

### Ninth pass (2026-11-24)

- **D8 (R28, R44; test does not cross the boundary).** R28's test
  (`packages/api/tests/guide.rs::a_program_is_the_owners_to_name`) calls the package's own
  `Ed::set_setting`, which is the real boundary for a native package's code. R44's
  (`core/tests/principals.rs::a_guarded_package_sets_only_its_own_settings`) calls
  `run_command_for_invoke_by` in the core with the principal given; a guarded package
  reaches `package-set` through the Lisp host's `run-command` and `setopt` messages, where
  the principal is worked out from the invoke the frame names (the eighth pass's D23 in
  `spec/security/principals.md` was a hole there). Both rules rest on
  `SettingOrigin::is_owners` (`core/src/settings.rs:108-110`), which is "not a package":
  an origin of `Lisp`, `Command` or `Program` counts as the owner's, so a request whose
  principal the host does not find is the owner's here too. No test sends a package
  setting from a guarded runtime through the host. Found by reading.

### Tenth pass (2026-11-24)

- **D9 (R48, R43; low, a promise wider than the code).** The doc of `Ed::acting_principal`
  (`packages/api/src/ed/capability.rs:21-28`) says it is `None` "only when the owner's key
  or the owner's own code ran it". It reads `Editor::acting_principal`
  (`core/src/principal.rs:383-388`), which is `None` whenever no `with_principal` span is
  open: in the native hooks the core runs from its own loop (`packages_poll`'s
  `BackgroundPoll`, `packages_waker`, `core/src/package/mod.rs:1553-1565`) and in a job's or
  a process's callback the core runs later, whoever started the work. helia uses it at the
  moment a command is asked to wait for trust (`packages/helia/src/lib.rs:941-947`), where
  it is right; a package that read it in a callback to decide whether to go on for the
  owner would be wrong. Found by reading.

### Round 10 (2026-11-25)

- **D9** Resolved: `Ed::acting_principal`'s doc says that `None` means no principal is
  known, not the owner's yes, and that work begun for a principal keeps the one read when
  it began. No test of its own (a doc).
- **D10 (R49; low).** A package still names its own principal to the process facade
  (`Principal::Core(NAME)`), so one native package could start the programs of another's
  list by naming it: native code is trusted (the threat model), and the facade lends no
  grant, so it cannot widen what a Lisp package holds (principals D53).

### Eleventh pass (2026-11-26)

- **D11 (R50, R49; minor, a contract break more than an attack).** `edom_api::process`
  re-exports the whole `Principal` (`packages/api/src/lib.rs:112-116`), and the choke point
  lets `Principal::Owner { .. }` run every program (`core/src/grants.rs:1038`) and
  `Principal::Lisp { package, .. }` use that Lisp package's grants: a native package can
  start any program as the owner, skipping its manifest's list, or as a Lisp package with
  its grants, against R49's "never the grants" and principals R83's "only the Lisp host
  names" the owner. The facade test looks for the text `Principal::Core(`
  (`packages/api/tests/facade.rs:446`), and `edom_api::net` still re-exports `NetPrincipal`
  whole, `Owner` included; `use ... NetPrincipal as N; N::Owner` passes the lint. D10 is
  wider than it says. `OwnerProof::owner_runtime` reaches packages through
  `pub use edom_core::principal` (`packages/api/src/lib.rs:52`; principals D60).

### Eleventh pass, fixes (2026-11-27)

- **D11** Resolved in part (SEC-0173): the facade test's principal lint
  (`names_another_principal`) refuses, in every package's code, an `Owner` or `Lisp`
  variant of any path, a principal type or module imported under another name, a glob
  import of principals or of the process, network or principal modules, the variants
  imported in braces, `owner_runtime` and `Principal::lisp(`; its fixtures are the ways
  round the old text search (`use ... NetPrincipal as N; N::Owner`). Not built: the type
  guarantee R50 prefers (a process facade that takes no principal, `edom_api::net`
  without `NetPrincipal::Owner`), which changes every package's calls; the lint is still
  text, if no longer one spelling.

### Fix round 11b (2026-11-27, SEC-0174)

- **D11** Resolved (SEC-0174): R50 holds by type. `edom_api::principal` is `Principal` alone
  (no `OwnerProof`); `edom_api::process::Principal` is the package's feature only (`Core`),
  `edom_api::net::NetPrincipal` only `CoreHosts` and `CoreOrigin`, each converted into the
  core's type at the choke point (`&Principal::Core(NAME).into()`); `Ed::start_process_to`
  and `Ed::may_run` take the facade's. Packages depend on `edom-core` only for their
  tests, so what the facade does not name a package's code cannot name, and the
  `compile_fail` examples on those modules check it. The text lint stays as a backstop.
