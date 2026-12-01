# Principals

## 1. Scope

Who every request the core serves is made for, and what each such principal may make the
core do: the owner's code, native packages, guarded Lisp and Elisp packages, the
remote-control client, web pages, and the claims the Lisp runtime makes about whose code
runs. It covers how the principal of a request is found at every depth (an invoke, a
`run-command` inside one, a hook's function, a timer, a prompt's action), the check every
native command passes while a principal other than the owner acts (the allow-lists), and
the rule that a prompt is answered only by the principal that opened it.

Not here: what a grant is and how it is kept ([grants-trust](grants-trust.md)); the
process, network and file choke points and the Racket guard
([broker](broker.md)); remote control's methods ([remote-control](../platform/remote-control.md));
web pages' own sandbox (WebKit's).

## 2. Terms

- **Owner**: the person at the keyboard. A key the owner typed is the owner's act.
- **Owner code**: the init files' Lisp packages (`--init` files and the default init,
  `lisp/init/main.rkt`), the libraries the owner approved by their content (owner
  libraries, R72), and native code compiled into edom. It runs with the owner's rights, in
  the owner's runtime, which holds nothing else (R70).
- **Connection**: the socket a runtime speaks on: the owner's runtime's, the sandbox's,
  remote control's eval runtime's. The principal of a request is its connection's (R69).
- **Package name**: the name the runtime gives a file it loads: the path relative to the
  Lisp root with `/` separators when the file is inside the root, else the whole path
  (`lisp-host/src/host.rs` `package_name`, after `canonicalize` of both).
- **Owner packages**: the set of package names the host gives the core with
  `Editor::set_owner_packages`, or *unset*.
- **Guarded principal**: a Lisp package that is not an owner package (including the name
  `(unknown)`), or the remote-control principal `remote-control`.
- **Confined principal**: a guarded principal with no directory of its own that may not
  register anything (the runtime's `confine-principal!`; today only `remote-control`).
- **Request's principal**: `Editor::principal()`, a `Principal` (R75): the principal of the
  request the core serves now, which the entry serving it set from the request or the
  work item; between requests edom's own (`Principal::Core("edom")`), never the owner.
  The *acting principal* of the older rules is its guarded part
  (`Principal::guarded_name`).
- **Owner proof** (`OwnerProof`): what makes a request the owner's (R75): a front-end
  input event's (a key, a click, a menu's command) or the owner's runtime's connection's;
  *read again* (`OwnerProof::replayed`) for his keys and commands edom reads again later.
- **Native command**: a command whose handler is Rust (`HandlerKind::Native`).
- **Owner-only prompt**: a prompt made with `Prompt::owner_only` or `Prompt::secret`.
- **Opener** of a prompt: the acting principal when it opened, or none (the owner); an
  owner-only prompt's opener is always none.
- **Process principal** (`edom_core::process::Principal`): `Core(feature)` or
  `Lisp { package, command }`, what the process choke point is told
  ([broker](broker.md)).

## 3. Interface

Rust (`edom_core`):

- `Editor::set_owner_packages(names)`: say which Lisp packages are the owner's.
- `Editor::is_owner_package(name) -> bool`, `Editor::principal_of_package(name) -> Option<String>`.
- `edom_core::principal::Principal::{Owner(OwnerProof), Core(&str), Package(String),
  RemoteControl(Option<u64>), Page(String), Unknown}`, with `named`, `is_guarded`,
  `is_owner_at_front_end`, `grant_name`, `guarded_name`, `replayed`, `same_party`,
  `remote_request`; `Principal::EDOM`.
- `OwnerProof::owner_runtime()` (the Lisp host's, for the owner's runtime only),
  `OwnerProof::replayed`, `input_event`, `read_at`, `from_front_end`; `InputEvent::{Key,
  Mouse, Menu}`. No other constructor is public (R75).
- `Editor::principal() -> &Principal`, `Editor::request() -> Request { principal, chain }`.
- `Editor::with_principal(principal, f)`, `Editor::with_chain(principal, chain, f)`,
  `Editor::set_acting_principal(principal) -> Principal`: run `f` as `principal`'s request
  (always set; there is no "no change").
- Front-end entries (R75, grants-trust R48): `Editor::handle_key(chord)` and
  `Editor::run_command(name, prefix)`, `Editor::menu_command(name, prefix, args)` are the
  owner's events when no request is served, else that request's read again;
  `Editor::handle_key_as(principal, chord)`, `Editor::run_command_as(principal, ...)` for
  everyone else; `Editor::kmacro_next_key_of()`, `Editor::take_replay_keys()` give each key
  with its principal. `RemoteInvocation::principal` carries a Lisp command's request to the
  host.
- `Editor::decide(&Request, RequestKind) -> Decision` (R78), `RequestKind` (exhaustive),
  `Decision = Result<(), Refusal>`, `Refusal { error, ask }`.
- `Editor::remote_control_serve(serial) -> Principal`,
  `Editor::remote_control_serve_end(before)` (R82).
- `Editor::command_edits_only(name) -> bool`; `Editor::mark_edits_only(name)`.
- `Editor::mark_evaluates(name)`, `Editor::command_evaluates(name) -> bool`,
  `Command::evaluates()`.
- `Editor::run_command_for_invoke_by(invoke, caller, principal, buffer, name, prefix_arg, args, original)`.
- `edom_core::REMOTE_CONTROL` = `"remote-control"`; `edom_core::grants::UNKNOWN_PACKAGE`
  = `"(unknown)"`.
- Owner libraries (R72, `edom_core::library_approval`): `library_content(path)`,
  `Editor::library_approval(path) -> LibraryAnswer`, `Editor::approve_library`,
  `Editor::unapprove_library`, `Editor::library_approved(hash)`,
  `Editor::set_library_approvals_file`, `Editor::wait_for_library_approvals_file`,
  `Editor::add_owner_library(name)`, `Editor::is_owner_library(name)`.
- `edom_lisp_host::route::Role::{Owner, Sandbox, Eval}`: which connection a host is.
- Constants (crate): `principal::EDITS_ONLY`, `principal::ACCEPTS_PROMPT`
  (`exit-minibuffer`, `exit-minibuffer-with-input`, `y-or-n-p-insert-y`,
  `y-or-n-p-insert-n`), `principal::FILE_COMMANDS`.

Protocol: the `package` field of `define-command`, `process-start`, `run-command`,
`read-from-minibuffer` and other requests (protocol version 5 on,
`docs/reference/protocol.md`) is the runtime's claim of whose code makes the request.

Racket (`lisp/runtime/package.rkt`, all `protect-out`): `current-package`,
`call-as-package`, `principal-procedure`, `confine-principal!`, `check-unconfined!`,
`call-with-owner-library`; `lisp/runtime/api.rkt`: `current-library-approver`.

Protocol 23: the query `(library-approval PATH)`, answered `((FILE SHA256) ...)` or
`not-approved`, possibly after other replies (R72).

Commands: `approve-library`, `unapprove-library`, `list-approved-libraries` (R72). No
settings or hooks.

## 4. Behaviour

### Who is the owner

- **R1** The host MUST give the core, before it serves any request of the runtime, the
  owner packages: the package names of its `--init` files and of the default init
  (`StartingHost::finish`).
- **R2** `is_owner_package(name)` MUST be false for `remote-control` and for any name a
  `use-package` declaration declares; otherwise, with owner packages set, true exactly
  when `name` is in the set and is not `(unknown)`; with owner packages unset (a host over
  a fake peer, a test), true.
- **R3** `principal_of_package(name)` MUST be `Some(name)` exactly when
  `is_owner_package(name)` is false.
- **R4** Native packages (compiled in) MUST be principals of the process choke point only,
  as `Core(name)` ([grants-trust](grants-trust.md#R1)); the commands they define are owner
  code and are not checked by R12.

### What the runtime claims

- **R5** The host MUST take a package name the runtime sends only if it is one it had the
  runtime load: its `--init` files, its `--package` files, the default init, or
  `remote-control`; any other name, or none, MUST be read as `(unknown)` (`known_package`).
  Over a connected stream with no list (fake peers) every name is taken.
- **R6** A command's package MUST be the package that defined it (`define-command`'s
  `package`, after R5); `describe-key` and `describe-command` name it.
- **R7** Inside the runtime, `current-package` MUST be a protected export, so code under a
  guarded package's inspector cannot set it to another name.

### The principal of a request, at every depth

- **R8** An invoke the core sends MUST run for: `remote-control` when remote control is
  being served and the command is not `remote-control-eval`; else
  `principal_of_package(command_package(command))`; else the owner.
- **R9** A request that names a package (R5) MUST run for that package's principal when it
  has one (R3); otherwise for the principal of the invoke it belongs to (R8, R10). A claim
  naming an owner package MUST NOT remove the invoke's principal (`request_principal`).
- **R10** A Lisp command started by `run-command` inside invoke *I* MUST run for the
  principal its `run-command` ran for (R9) when there is one, else for
  `principal_of_package` of its own package. So an owner's Lisp command that a guarded
  package runs acts for the guarded package.
- **R11** A hook's run MUST carry no principal of its own: each function's requests carry
  its package (R9). A timer's function MUST run as the package the runtime names for it
  (R9; the host passes it as `principal` to `run_command_for_invoke_by`).
- **R12** While `run-command` serves a request with principal *P*, the core MUST make *P*
  the acting principal (`with_principal`) for the whole command, every native command it
  runs in turn at any depth included, and MUST set the process choke point's on-behalf
  principal to *P* for the same span ([broker](broker.md#R9)). Both MUST be restored when
  the command returns.
- **R13** While remote control is served (`set_remote_control_serving(true)`) and no other
  principal acts, the acting principal MUST be `remote-control`, and the on-behalf
  principal of the choke point too.
- **R14** Remote control's own plumbing MUST run as the owner: a `run-command` of
  `remote-control-answer` from `remote-control-eval`, with no principal named, while
  remote control is served, runs with serving switched off for its length.
- **R15** `process-start` MUST be made for `Lisp { package, command }` where `package` is
  `remote-control` inside `remote-control-eval`, else the package that defined the
  invoke's command, else (outside any command, or in a hook's run) the package the runtime
  named (R5). Inside an invoke whose command is declared below `external` it MUST be
  refused with `effect-denied`.
- **R16** A `run-command` that names no invoke MUST be refused (`effect-denied`) unless its
  package (R5) is an owner package and the runtime is loading (before `ready`, or while a
  package `use-package` fetched loads); it MAY then run native commands only.

### What a guarded principal may run

- **R17** Every native command that starts while an acting principal *P* is set MUST be
  checked by `principal_may_run(P, name, args)` before it runs, however deep (called from
  `run_with` for every native command, through `may_run_native_now`). The first of these
  that applies decides:
  1. `command_evaluates(name)`: refused (`effect-denied`, "P may not run NAME: it
     evaluates code with the owner's rights").
  2. `name` is in `ACCEPTS_PROMPT` and a prompt is open: allowed exactly when the prompt's
     opener is *P* (R24); else `effect-denied`.
  3. `name` is in `FILE_COMMANDS`: R19.
  4. `name` is `package-set`: allowed when its first argument is a string naming *P*'s own
     package (*P* itself, or the Lisp package whose manifest's `source` is *P*), and *P*
     is not `remote-control`; else `not-granted` ("only the owner sets the settings of a
     package other than the code's own"). A setting that names programs stays the
     owner's whoever sets it ([grants-trust](grants-trust.md#R6)).
  5. `command_package(name)` is *P* (a mode *P* defined), or `command_edits_only(name)`:
     allowed.
  6. *P* is `remote-control` and `remote_control_may_run_more(name)` (R20): allowed.
  7. Otherwise refused (`effect-denied`, "P may not run NAME: code that is not the owner's
     runs only the commands that edit the buffer, and those the owner granted it").
- **R18** `command_edits_only(name)` MUST be true exactly for the names of `EDITS_ONLY`
  and those `mark_edits_only` added (evil's generated motions, text objects and character
  readers). `EDITS_ONLY` MUST NOT hold a command that is `external`, nor one that is not
  native, and MUST hold no yank, paste or copy command.
- **R19** A file command run for *P*: for `remote-control`, allowed exactly when R20 holds,
  else `effect-denied`. For any other *P*: its path is the string argument (`find-file`,
  `find-file-other-window`, `write-file`), the ex command line's argument or else the
  string argument (`evil-edit`, `evil-ex-read`; `evil-write` falling back to the buffer's
  file), or the buffer's file (`save-buffer`, `revert-buffer`, `evil-update`). A path
  starting with `!` MUST be allowed here (the program it names is held at the choke
  point). With no path the command MUST be allowed (it prompts, and the prompt is *P*'s,
  R23). Otherwise the path, expanded against the buffer's default directory and with every
  link followed as far as it exists (`real_path`), MUST be covered by a `file` grant of
  *P* ([grants-trust](grants-trust.md#R11)), which is taken: a `once` grant is one run of
  one command ([grants-trust](grants-trust.md#R7), SEC-0112); if not, the owner MUST be asked for a `file`
  grant of *P* on the path's parent directory and the command refused (`not-granted`,
  naming the path, "read" or "write", and the directory).
- **R20** `remote_control_may_run_more(name)` MUST be true when the command is `pure`, the
  owner's `remote-control-grants` holds `external`, a `command` grant
  (`remote-control`, `command`, NAME) exists, or the remote-control request being served
  was approved by the owner.
- **R21** Inside a Lisp command's `run-command`, a native command that is not the
  outermost MUST be refused (`effect-denied`) when it is `external` and the class of the
  Lisp command that asked does not permit `external` (`acting_class`).
- **R22** `run-command` MUST be refused (`effect-denied`) when the caller's declared class
  does not permit the command's class; `exit-minibuffer` counts as `external` for this
  check. A `run-command` in the minibuffer while it holds an owner-only prompt MUST be
  refused (`effect-denied`).

### Prompts are their opener's

- **R23** A prompt that is not owner-only MUST record as its opener the acting principal
  when it opens (`MinibufferState::opened_by`); an owner-only prompt MUST record none.
- **R24** When a prompt is accepted while a principal *P* acts, its action MUST NOT run
  unless the opener is *P*; the refusal is `effect-denied` ("P may not accept a prompt it
  did not open") and is shown in the echo area.
- **R25** A prompt's action MUST run with the opener as the acting principal (R12),
  whoever's key accepted it.
- **R26** An owner-only prompt MUST be accepted only by a command that ran from a key
  (`Invocation::last_key` is set); otherwise `effect-denied` ("Only a key typed by the
  owner answers this question").
- **R27** While an owner-only prompt is open, a Lisp batch whose buffer is the minibuffer,
  or one of whose tree operations names a node within the minibuffer or an ancestor of it
  (as node, parent, or a move's new parent), MUST be refused (`effect-denied`).

### Secrets

- **R28** A query that reads text (`buffer-substring`, `char-after`, `text-property`,
  `document`, `element-by-id`, `search`, `looking-at`, `looking-back`, `elements`) or its
  line structure (`forward-line`, `line-end`, `line-number`, `count-lines`, `overlay`) in a
  concealed buffer, or `text`/`node` of a node in one, MUST be refused for every caller
  (`effect-denied`); so MUST `point` and `point-max`, whose answers are the secret's
  length and the timing of its keys ([minibuffer](../input/minibuffer.md) R90; D30).

### Timers

- **R29** `timer-start` and `timer-cancel` run for a principal *P* MUST be refused
  (`effect-denied`) on a handler whose subscribing package's principal is not *P*; a
  timer *P* started whose handler is not subscribed yet MUST be checked when due and
  dropped if the handler is another's.
- **R31** (SEC-0094) A timer's repeat MUST be at least `MIN_REPEAT` (10 ms), an idle
  timer's too; an idle timer that repeats MUST wait at least `MIN_REPEAT` of idleness and
  runs once per idle time. Before any key, edom MUST count as idle since the first time
  timers are run (one idle time, not a new one at every call).

### Pages

- **R30** A web page MUST NOT be able to send protocol requests or run commands; its
  fetches through the core are made as `NetPrincipal::Subresource { page }`
  ([broker](broker.md#R20)) and its views carry the local-network rule list
  (`webview/src/guard.rs`).

### Hardening: the check and its use

- **R32** A native file command run for a guarded principal *P* MUST read or write the file
  R19 checked: it MUST use the resolved path R19 granted (not its argument again), and
  MUST open it without following a link in its last component (`O_NOFOLLOW`), so that a
  link changed between the check and the open cannot make it read or write outside the
  grant. A command that writes through a temporary file and a rename (the save writer)
  MUST create the temporary file in the granted directory.
- **R33** A principal other than the owner MUST NOT write the system pasteboard, by any
  command at any depth: every kill-ring entry a command adds while a guarded principal acts
  (`with_principal`), and the newest if it made it longer, MUST be kept off the pasteboard
  as remote control's are (`KillHow::Remote`, remote-control spec). This is the general form
  of audit H3. Yanks, pastes and copies stay off `EDITS_ONLY` (R18).
- **R34** A native command run for a guarded principal that names a buffer by id (as
  `setq-local`'s third argument does) MUST be refused (`effect-denied`) when that buffer is
  concealed (R28) or is the minibuffer while an owner-only prompt is open (R27).
- **R35** Changes to what the owner allowed (trust roots, saved grants, blankets, the
  remote-control settings, a setting that names programs) MUST NOT be made for a principal
  other than the owner at any depth ([grants-trust](grants-trust.md#R37),
  [grants-trust](grants-trust.md#R6)).

### Hardening: bounds on what a principal can make the owner face

- **R36** A guarded principal MUST open at most 5 prompts in 10 s by the editor's monotonic
  clock, and none from a timer, a hook or a process callback while the owner has typed a
  key in the last `QUESTION_DELAY`; past either, `read-from-minibuffer` is refused `busy`
  without opening anything. (As SEC-0100 bounds a page's questions.)
- **R37** A guarded principal MUST hold at most 100 of the `MAX_TIMERS` (1000) timers;
  `timer-start` past that is refused (`effect-denied`, "P has 100 timers"), so that one
  package cannot take the timers of the owner's code.
- **R38** Work a guarded principal started that goes on after its command returns (a
  prompt's action, a process's callbacks, a deferred hook, a command left running in the
  background) MUST run for that principal, never for the owner: the principal is carried
  with the work, not taken from the moment it runs. Remote control's commands that go on
  after the serving window are such work (SEC-0104's residual).
- **R39** The owner packages MUST fail closed: in a host connected to a real runtime, an
  unset set (R2's last case) MUST make no package the owner's but the init files the host
  loaded; only a host over a fake peer for tests MAY treat every name as the owner's, and
  it MUST say so in its type (`LispHost::from_stream` for tests only).
- **R40** A request the runtime sends for an invoke that has ended MUST be refused
  (`not-running`), never served as the owner's: R9's fallback to the invoke's principal
  MUST NOT become "no principal" because the invoke is gone.

### The attackers, one by one

For each attacker of [`docs/threat-model.md`](../../threat-model.md): what it reaches, what
it MUST NOT do, the choke point that holds each property, and the test. **Guard-only**
marks a property that only the in-process Racket guard (broker R23 to R32) holds: an escape
of that guard is the owner's rights, until the sandbox (SEC-0108, broker R49, R50) puts an
operating-system boundary under it.

- **R41** *A web page* reaches its own origin, what its profile's cookies give it, and the
  questions it may ask (at most 3 waiting, 5 in 10 s, none while hidden). It MUST NOT send a
  protocol request, run a command, read the tree's other nodes, reach a local host from a
  public page (on any redirect hop), read a `file:` URL, or ask a question no window shows.

  | Property | Choke point | Test |
  |---|---|---|
  | no request or command (R30) | no message handler but the mirror's; WebKit's sandbox | `webview` tests (web spec) |
  | no local host from a public page, on any hop | `NetAccess::check`, `fetch_as` (broker R4, R5); `webview/src/guard.rs` rule list | `core/src/net.rs::a_page_reaches_what_its_principal_may`, `::every_redirect_is_checked_as_the_first_url_was`, `webview/src/guard.rs::tests::local_private_and_tailnet_hosts_are_matched` |
  | bounded questions, none out of sight | the page's question queue (SEC-0100) | `core/tests/web_ask.rs::a_page_cannot_flood_the_minibuffer_nor_ask_out_of_sight` |
  | its title, a download's name cleaned | `unicode::shown_name` (SEC-0101), `clean_name` (SEC-0087) | `core/src/unicode.rs` tests, `core/src/web/download.rs` tests |
  | a PDF it serves cannot leave PDFKit's parser | none: parsed in edom's process (SEC-0099) | untested; a known limit |

- **R42** *A terminal program* (and what it prints, a remote host's shell among them)
  reaches its own terminal only: its screen, the buffer's name and directory through cleaned
  titles and OSC 7, the replies to its own queries, and, as a program of the user, the edit
  server through `EDOM_EDIT_SOCKET` and `EDOM_EDIT_TOKEN`. It MUST NOT write or read the
  pasteboard or the kill ring, make a directory trusted, run a command, open a link the
  owner did not choose with the address shown, or get a reply holding text it chose.

  | Property | Choke point | Test |
  |---|---|---|
  | no clipboard (OSC 52) | no clipboard callback given to libghostty (terminals R8, R150, SEC-0114) | `terminal/tests/state.rs::clipboard_requests_of_a_program_are_ignored` |
  | titles and OSC 7 cleaned and bounded | `shown_name`, `reported_dir` (terminals R38, R39) | terminals spec |
  | OSC 7 never trusts a directory | each feature's `trusted_or_ask` ([grants-trust](grants-trust.md#R28), terminals R152) | `core/tests/trust.rs::an_untrusted_repository_runs_nothing_until_it_is_trusted` (the trust side) |
  | links say where they go | `link_check::doubt` (terminals R40) | terminals spec |
  | no reply echoes its text | libghostty's query answers (terminals R151) | unverified for libghostty |
  | a program run in it opens files only held | the edit server's token and hold ([remote-control](../platform/remote-control.md) R107 to R110) | `core/tests/edit_server.rs::what_the_edit_server_opens_is_held_until_the_owner_acts` |
  | its input and replies bounded | the daemon's queues (terminals R124 on) | untested (terminals D14) |

- **R43** *A language server or other spawned program* runs as the user with full rights
  (the threat model's "a process grant is a code-execution grant"): edom does not confine
  what it does. edom bounds only what reaches it back: a server's messages (headers at most
  8 KiB and 64 lines, 64 messages or 8 ms a poll, SEC-0103), its edits (no file outside its
  root by encoding, SEC-0103), a program's output (processes R20, R54). It MUST NOT be started
  in an untrusted directory, under the code hold, by a relative `PATH` entry, or for a
  guarded principal without that principal's process grant.

  | Property | Choke point | Test |
  |---|---|---|
  | only in a trusted directory | `ProcessAccess::check` step 2, `runs_code_from` (broker R11) | `core/tests/trust.rs::an_untrusted_repository_runs_nothing_until_it_is_trusted` |
  | not while an `open` holds code | `ProcessAccess::set_code_held` (broker R11 step 1, remote-control R98 to R100) | `tests/integration/tests/remote_control.rs::an_opened_file_starts_nothing_until_the_owner_acts` |
  | no relative `PATH` lookup | `ProcessAccess` (broker R14) | `core/src/process.rs::relative_path_entries_are_left_out` |
  | a guarded principal's grant at any depth | on-behalf principal (broker R11 step 4, R12) | `core/tests/principals.rs::programs_need_a_process_grant_whichever_feature_starts_them` |
  | its edits stay in its root | `path_of` (lsp spec, SEC-0103) | lsp spec |
  | its output bounded | the process readers (processes R20, R52, R54) | processes spec (processes D4: the outbox is not) |
  | a granted program in an untrusted directory | `runs_code_from` on its `process-start` ([processes](../platform/processes.md) R75) | untested end to end |

- **R44** *A guarded package* (and remote control's `eval`, which runs as one) reaches: its
  own directory (read and write), the readable roots (read), what the owner granted it by a
  typed key (programs by exact name, hosts, directories, commands), the commands that only
  edit (R18) and its own, the buffers' text through queries but not a concealed one (R28),
  timers of its own functions (R29), prompts it opened (R24). It MUST NOT: run code with the
  owner's rights (R17.1, SEC-0081, SEC-0088, SEC-0105), set another's settings or a setting
  naming programs (R17.4, grants-trust R6), change grants or trust (R35), answer an
  owner-only prompt or edit its minibuffer (R26, R27), write the pasteboard (R33), choose its
  programs' environment or run `edom-ptyd`/`edom-ctl` (broker R38, R39), redefine the owner's
  functions, macros, properties or owner-only variables (SEC-0084, SEC-0092), leave code
  behind if confined (broker R31), flood the owner with questions (grants-trust R32, R36,
  R37).

  | Property | Choke point | Guard-only | Test |
  |---|---|---|---|
  | native commands checked at every depth | `principal_may_run` from `run_with` (R17) | no | `core/tests/principals.rs::other_commands_are_refused_and_the_owners_run` |
  | file commands only where granted | `principal_may_use_file` (R19, R32) | no | `core/tests/principals.rs::writing_files_needs_the_owners_grant`, `::reading_files_needs_the_owners_grant_and_the_owner_is_asked` |
  | programs only granted, in the owner's environment | `start_process`, `ProcessAccess::check` (broker R11, R38, R39) | no | `core/tests/grants.rs::a_guarded_package_runs_its_programs_in_the_owners_environment`, `::a_guarded_package_never_runs_edoms_own_relays` |
  | prompts their opener's; owner-only by key | `MinibufferState::opened_by`, `last_key` (R23 to R26) | no | `core/tests/principals.rs::only_the_principal_that_opened_a_prompt_accepts_it_and_its_action_runs_as_that_one` |
  | a secret read by nobody | `refuse_secret_query` (R28) | no | `core/tests/principals.rs::a_secret_being_typed_is_read_by_nobody` |
  | timers its own | `timer_start` (R29, R31) | no | `core/tests/principals.rs::a_timer_runs_only_its_starters_own_function` |
  | which package a request is for | the runtime's `package` claim, held by R5 and R9 | **yes** (`current-package` protected, R7): an escaped package claims an owner package for a hook's or a timer's request and runs as the owner | `lisp/runtime/tests/package-test.rkt` "a package cannot use ffi/unsafe or claim to be another package" |
  | Racket file and network access | `make-guard` (broker R24, R25, R40 to R42) | **yes** | `lisp/runtime/tests/package-test.rkt` "a package may not read the owner's files, and the core is told", "a package has no network unless granted", "a link in a package's directory does not reach outside it" |
  | no programs from Racket (`subprocess`) | `make-guard`'s `execute` refusal (broker R24) | **yes** | `lisp/runtime/tests/package-test.rkt` "a package cannot run programs" |
  | no FFI, no runtime internals, no sockets | inspector, `protect-out` (broker R29, SEC-0082) | **yes** | `lisp/runtime/tests/package-test.rkt` "a package cannot reach the runtime's sockets, client or Elisp internals", "connecting to a Unix socket asks the guard" |
  | what it raises or returns never runs as the owner | `call-as-package`'s thread, `plain-value` (broker R26 to R28) | **yes** | `lisp/runtime/tests/package-test.rkt` "a value a package raises is printed under its guard, never as the owner (SEC-0081)", "an abort to the default prompt ends on the package's thread, under its guard", "a package's flush callback never runs as the owner" |
  | its Elisp runs as it; the owner's code stays the owner's | `elisp-lite` cells, claimed lambda lists (SEC-0084, SEC-0092, SEC-0105) | **yes** | `lisp/runtime/tests/elisp-guard-test.rkt`, `lisp/runtime/tests/elisp-lambda-guard-test.rkt` |
  | its faces its own, readable | `register-face!` (SEC-0106) | **yes** | `lisp/runtime/tests/face-guard-test.rkt` |
  | its memory bounded | a custodian of its own (broker R43) | **yes** | untested (broker D10) |
  | no GUI library | `load` check (broker R30) | **yes** | untested |

- **R45** *The remote-control client* (`edom-ctl`, any program holding `ctl.token`)
  reaches: `open` of any file or directory the user can read, held until the owner acts;
  `run` and `keys` of `pure` commands, non-`external` Lisp commands and commands that only
  edit, hearing back only that it was done; more only with the owner's yes for the request,
  the `external` capability or a command grant; with `remote-control-reads`, queries,
  `eval` and events. It MUST NOT, whatever its grants: run a command that evaluates code
  with the owner's rights, set its own settings, answer an owner-only question or type into
  a prompt it did not open, read anything while reads are off, write the pasteboard, keep an
  `always` grant, trust a directory or change a grant (R35), start a project's code from
  what it opened ([remote-control](../platform/remote-control.md) R102).

  | Property | Choke point | Guard-only | Test |
  |---|---|---|---|
  | only the user's processes with the token | peer check and constant-time token (remote-control R8, R13) | no | `core/src/remote_control.rs::tests::only_the_same_user_is_served` |
  | only what it may run, at every depth | remote-control R28, R17 here | no | `tests/integration/tests/remote_control.rs::an_external_command_waits_for_the_owner` |
  | no evaluating command | `command_evaluates` (R17.1, SEC-0088) | no | `tests/integration/tests/remote_control.rs` (a `local` command declared as evaluating) |
  | no foreign prompt, no owner-only question | remote-control's `busy` checks (SEC-0104 M3) | no | `tests/integration/tests/remote_control.rs::a_client_does_not_type_into_the_owners_prompt`, `::a_yes_does_not_skip_the_prompt_checks` |
  | reads off | the server's method table (SEC-0104) | no | `tests/integration/tests/remote_control.rs::actions_only_by_default_nothing_is_read_back`, `::the_client_cannot_turn_reads_on` |
  | kills off the pasteboard | `KillHow::Remote` (R33) | no | `tests/integration/tests/remote_control.rs::what_a_client_kills_stays_off_the_pasteboard` |
  | `open` starts nothing | the hold and the code hold (remote-control R98 to R100) | no | `tests/integration/tests/remote_control.rs::an_opened_file_starts_nothing_until_the_owner_acts` (remote-control D17, D18: vc and the session do not check the hold) |
  | `eval`'s files, network, requires, `exit`, memory | `confine-principal!`, the guard, its custodian (remote-control R103) | **yes** | `lisp/init/tests/remote-control-test.rkt` "it may not leave code behind" |
  | no trust or grant change | R35, grants-trust R37 | no | `core/tests/principals.rs::only_the_owner_changes_what_is_trusted_and_granted` |

- **R46** *A malicious file or repository* (opened, visited, cloned or unpacked) reaches what
  edom reads of it: its text, its names, its `.envrc`, its version-control configuration,
  its build scripts, a `.helia` socket path, a PDF or an HTML page. It MUST NOT run code
  before the owner trusts its directory by a typed key, nor change what is trusted or
  granted.

  | Property | Choke point | Test |
  |---|---|---|
  | no project code until trusted | `trusted_or_ask` and `runs_code_from` ([grants-trust](grants-trust.md#R28), broker R11) | `core/tests/trust.rs::an_untrusted_repository_runs_nothing_until_it_is_trusted`, `::helia_runs_nothing_in_an_untrusted_notes_tree`, `packages/envrc/tests/envrc.rs::trust_declined_means_no_allow_question_and_no_direnv` |
  | a `.envrc` runs only if allowed outside edom, and only trusted | envrc (grants-trust R29) | `packages/envrc/tests/envrc.rs::allow_in_an_untrusted_directory_asks_for_trust_first` |
  | a socket it names must be the owner's with the owner behind it | `connect_own_socket` (broker R9, R44, SEC-0074) | `core/src/net.rs::only_a_socket_of_the_owners_is_connected_to` |
  | a FIFO or device where a file was is not read | `RealFs::read` (files R12) | files spec |
  | its directory names cannot become another trusted root | grants-trust R33, R36 | untested (grants-trust D8, D11) |
  | no file-local variables, no `.dir-locals.el`, no `eval:` | not implemented, and MUST NOT be without a trust check | untested |
  | its HTML and CSS parsed in edom's process | none (F-30): html5ever and Stylo in-process | untested; a known limit |
  | its source parsed in edom's process | none: tree-sitter's generated C parsers and hand-written C scanners, no size bound or deadline ([syntax](../engine/syntax.md) §7) | untested; a known limit |
  | what a program prints of it (a file `cat`ed in a terminal) parsed in edom's process | none: libghostty-vt, built with Zig's safety checks on, so a bug it reaches stops edom ([terminals](../platform/terminals.md#R176)) | untested; a known limit |
  | its PDFs parsed in edom's process | none: PDFKit, for a local file as for a page's (SEC-0099, [pdf](../web/pdf.md) §7) | untested; a known limit |
  | its local HTML page cannot reach local hosts | broker R47 | untested (broker D13) |

- **R47** *Another local process of the same user* is out of scope (the threat model): it
  can do what the user can. edom MUST still hold what it can against it: it MUST NOT have a
  changed or planted grants, trust, init-digest, extension or permission file taken
  ([grants-trust](grants-trust.md#R18), R31, R43), read the sealed web data at rest, reach
  `edom-ptyd`, remote control or the edit server without reading a token file of mode 0600
  (terminals R163, remote-control R107 to R110), or connect to a socket of edom's from
  another uid. Any process that reads a token has that server's power; the edit server
  then opens files held, and may end the hold through a forwarded URL
  ([remote-control](../platform/remote-control.md) D16).

  | Property | Choke point | Test |
  |---|---|---|
  | a planted grants file is not used | `FileSeal::open_new` (grants-trust R18) | `core/tests/grants.rs::a_grants_file_that_edom_did_not_seal_is_not_used`, `shell/src/cookies.rs::the_apps_seal_refuses_a_planted_file_sealed_from_the_start` |
  | a planted or plain trust file taken at most once | `read_sealed_once_plain` (grants-trust R31) | `core/tests/trust.rs::the_trust_file_is_sealed_and_a_plain_one_is_taken_only_once` |
  | a run without a key reads neither file | grants-trust R43 | untested (grants-trust D13: today it reads them plain) |
  | ptyd only with its token | the hello's token (terminals, SEC-0083) | `terminal/tests/ptyd.rs::a_hello_without_the_daemons_token_is_refused` (terminals D13: a slow hello holds a slot) |
  | the edit server only with its token | `edit.token` (SEC-0111) | `core/tests/edit_server.rs::a_request_without_the_token_is_refused` |
  | sockets 0600 from the moment they are reachable | `bind_private_socket` (broker R10) | `core/src/net.rs::a_socket_listened_on_is_private_and_one_in_use_is_refused` |
  | another uid refused on every socket | `getpeereid` (broker R9, R44; remote-control R8) | `core/src/remote_control.rs::tests::only_the_same_user_is_served` |

### Hardening, second pass (2026-11-21)

- **R48** *Who each request is for, across the parts (stated here once).* The other parts
  cite this rule rather than restate it. For each kind of request the principal is the one
  R8 to R13 give the request that carries it, and the check is the one named:

  | Request | Principal | Check |
  |---|---|---|
  | a command, at any depth | the acting principal (R12, R13) | R17 (`principal_may_run`) |
  | binding, unbinding or labelling a key (`keymap-set`, `bind-key`, `unbind-key`, `label-key`) | R9: the claimed package's principal, else the invoke's | `package_may_bind` ([keymaps](../input/keymaps.md#R90)) |
  | advice, `define-command`, `define-setting`, `define-mode`, `define-face` | as for keys | each one's own-name check |
  | opening, typing into and accepting a prompt | the opener (R23); acceptance R24 to R26 | `opened_by`, `last_key` and the key's source ([grants-trust](grants-trust.md#R47), R48 there) |
  | a setting's value (`package-set`, `setopt`, a prompt) | the acting principal | R17.4; [grants-trust](grants-trust.md#R6); [remote-control](../platform/remote-control.md) R25 |
  | a program | the on-behalf principal (R12) | [broker](broker.md#R11) |
  | a remote-control request | `remote-control` (R13) | [remote-control](../platform/remote-control.md) R28, R29 |
  | work that runs later (R38, R49) | the principal of the request that queued it | R49 |

  The secrets a prompt reads are covered by R28 and R34 for the queries and commands of a
  principal; where a secret may never go (kill ring, history, undo, session, logs,
  replies) is stated once in [minibuffer](../input/minibuffer.md) (secrets). The hold on what
  remote control opened is stated once in [remote-control](../platform/remote-control.md)
  R98 to R100 and R113.
- **R49** *Deferred work keeps its principal* (R38, made exact). Each piece of work that
  edom queues to run after the request that caused it MUST record the acting principal and
  whether remote control was being served when it was queued, and MUST run under them
  (`with_principal`, serving), or be dropped when it cannot. This covers:
  1. a use-package lazy call (`LazyCall`): a stub's command, run once its package has
     loaded (`run_lazy_call`);
  2. keys left waiting for a package's keymap (`keymap_wait`) and replayed once it arrives
     (`take_replay_keys`);
  3. a command a feature reruns after the owner answers a trust question (helia's
     `after_trust`);
  4. a prompt's action, a process's callbacks, a mode body, a command left running in the
     background (R25, R38).

  A function that a use-package `#:hook` pair runs for an event is not deferred work of the
  request that fired the event: it runs as its own package's (R11, the owner's for the
  owner's pairs), and it MUST NOT count as a command the owner chose
  ([remote-control](../platform/remote-control.md) R114).
- **R50** *What a guarded principal can defer.* A guarded package can reach R49.1 only for
  a stub of its own package (any other stub is `external` and not its own, so R17.7 refuses
  it); it cannot reach R49.2, since no Lisp request feeds keys (the protocol has no such
  message). Remote control reaches both (R49.1 with the owner's yes for the stub or the
  `external` capability; R49.2 through `keys`). A future request that feeds keys (an
  `execute-kbd-macro`) MUST carry its principal into R49.2.

### Hardening, third pass (2026-11-22)

- **R51** *Undo is an edit.* `undo`, `redo` and every command that replays undo steps
  (`undo-tree-visualize`'s moves, evil's `u` and `C-r`, `undo-only`) run while a principal
  other than the owner acts MUST be refused (`effect-denied`, "P may not edit NAME: only
  the owner edits it") when a step they would replay changes a buffer that takes only the
  owner's edits (R44: a rebase's list, an editable export), exactly as an edit of it is
  refused; the replay MUST pass the same check as `Editor::edit` and a batch. Otherwise
  a guarded package (or remote control's `run`) that runs `undo` there brings back a line
  the owner deleted, or `redo` re-applies a `drop` the owner took back, in text a program
  then runs or writes back as the owner. That `undo` and `redo` are in `EDITS_ONLY` is
  right for the package's own buffers. (D21.)
- **R52** *Spellings of a path.* Every check of this file that compares paths (R19's file
  grants, R32's resolved path) MUST compare them as [broker](broker.md#R59) says: one
  spelling per file, case and Unicode normalization as the volume stores them; a spelling
  the check does not recognise only refuses.

### Principals across two runtimes (2026-11-22, SEC-0150)

- **R53** With the sandbox of guarded packages ([broker](broker.md#R62)), R5 MUST hold per
  connection: the owner's runtime's host takes its init files, the default init,
  `remote-control` and the packages it was asked to load; the sandbox's host only the
  `--package` files and the packages it was asked to load, and never an init file's name,
  `remote-control`, or a name it declares while loading ([broker](broker.md#R50)). A request
  of the sandbox that names no principal, or one it does not hold, MUST be made for
  `(unknown)`, never for the owner, at every place R9 and R10 would otherwise give the owner
  (a batch, a binding, a prompt, a face, a process request outside an invoke). A command's
  invokes go to the runtime whose connection defined it, so a principal's code runs in the
  runtime that holds it, and a chain of `run-command` across the two keeps its principal
  ([broker](broker.md#R63)).

### Hardening, eighth pass (2026-11-24)

- **R54** *A query is answered for whoever asks.* Every `query` MUST be answered for the
  principal R9 gives the request: the principal of the live invoke it names; else, for the
  sandbox, `(unknown)` as R53 says, never the owner. A query that names an invoke which has
  ended, or names none while guarded code runs (a thread it started, a package's load), MUST
  NOT be answered as the owner. The runtime library MUST name the running invoke in every
  query it sends, the buffer backend's (`buffer-substring`, `char-after`, `point`) included.
  The reads this guards are every principal-dependent answer: a page's text and nodes
  (spec/web/browser-security.md#R29), `last-kbd-macro` (spec/input/kmacro.md#R124).
- **R55** *An undo step held for one principal is not joined by another's edits.* An
  edit made for a principal other than the one an undo step is held for (evil's insert
  visit, spec/input/evil.md#R7; a scheduled playback's step between its slices,
  spec/input/kmacro.md#R27) MUST get a step of its own: a native command run for
  remote control or a guarded package MUST NOT take the held group.
- **R56** *Putting the owner's kept state back is the owner's.* Commands that replace what
  edom keeps for the owner with an earlier copy (`web-restore-site-data`,
  `history-restore-backup`) MUST be refused (`effect-denied`) for every principal but the
  owner, whatever was granted, as R35's grant and trust changes are: a principal holding
  `external` would otherwise roll the owner's logins or history back with no question.

### Hardening, ninth pass (2026-11-24)

- **R57** *Every request says whose it is, in either runtime.* A request whose principal
  R9 takes from the package that makes it (a hook run's batch, query or prompt, R11; work
  outside any invoke: a package's load, a thread it started) MUST carry that package, in
  every message kind that can make it: `ops`, `query` and `read-from-minibuffer` as well as
  those that already do. In the owner's runtime, which holds guarded packages loaded from
  the owner's directories ([broker](broker.md#R62), `#:load-path`), a request that names
  no package and no live invoke whose principal is known MUST be made for `(unknown)`
  whenever guarded code may have made it, never for the owner. R40 MUST hold for every
  request kind that names an invoke, `query` included: a query for an invoke that has ended
  MUST be refused (`not-running`), not answered for the runtime's floor.
- **R58** *A preview shows only what its opener may read.* A prompt that previews files
  (`find-file`'s, any `Category::Files` prompt) and was opened by a principal other than
  the owner MUST NOT visit, read or show a file that R19 would not let that principal read
  with a granted `find-file`; either it previews nothing, or each previewed file passes
  `principal_may_use_file` for the opener first. The same holds for every other side effect
  a prompt's selection causes before it is accepted (a theme shown, a buffer peeked at): it
  is checked for the opener as the accepted action would be.
- **R59** *The owner's settings are his* (D29; the owner's decision, 2026-11-24). A setting
  the owner's init files or his runtime's code define (`define-setting`, a `defcustom`)
  MUST NOT be sent to the sandboxed runtime, which is told only of settings its own
  packages define; and a `setting` query MUST be answered for a principal other than the
  owner only for its own settings (R44's own package, `setting_is_principals`), its own
  package's (`PACKAGE-NAME`), and the core's (those no Lisp defined: `fill-column`, a
  theme, a face), and refused (`effect-denied`) for every other: the owner's, another
  package's, a native package's. A secret belongs in the secret store all the same.

### The inversion (SEC-0166, 2026-11-24)

Ninth pass's resolution. A request, edit, query, prompt, hook run, timer, thread or
background continuation is the owner's only when it provably is: the owner's key ran the
owner's command (the live invoke says so), or the request names one of the owner's init
files as its package. Anything else is the principal it provably belongs to, or
`(unknown)`, which has no rights. Protocol 21 makes every `ops`, `query`,
`read-from-minibuffer` and `run-command` name its package (`current-package`; the buffer
backend sends one package's operations per batch); the host's `principal_of`
(`lisp-host/src/host.rs`) decides every request kind by it: (1) a named package that is not
the owner's acts as itself whatever invoke it names; (2) else a live invoke whose
principal is known; (3) else, outside any invoke, in a hook's run and in remote control's
`eval` (`Live::by_function`), only the owner's init file named is the owner's, and nothing
named is `(unknown)`'s. A query naming an ended invoke is refused, as its batches were.

### Hardening, tenth pass (2026-11-24)

The inversion decides who a request is for; this pass asked what each principal can still
do once it is decided, and which requests the decision point never sees.

- **R60** *A program is started for the principal of the request that starts it.* A
  `process-start` MUST be made for the principal `principal_of` gives the request (the
  inversion, R57), exactly as a batch or a query is: a named package that is not the
  owner's as itself, inside the owner's command too; an owner's Lisp command another
  principal *P* runs (R10) for *P*, so that *P*'s process grant is the one checked (the
  on-behalf principal of R12, which today exists only while a native command runs); remote
  control's command for `remote-control` whether or not the serving window is still open
  (R38). The command's defining package is only the `command` half of `Principal::Lisp`
  and the name the owner is asked about. This replaces R15's "the package that defined
  the invoke's command", which was written before a package's code could run inside
  another's command.
- **R61** *A guarded principal runs the owner's Lisp commands only as it runs his native
  ones.* R17's check MUST be made for every command that starts while a principal other
  than the owner acts, Lisp commands included, before the invoke is sent: an owner's Lisp
  command (one whose package is an owner package) MUST be refused to *P* unless *P* holds
  a `command` grant for it, it is a mode command *P* may run (R17.5), or R20 allows it to
  remote control. The core holds an owner's Lisp command to *P* (R10), but its body runs
  in the owner's runtime as the owner's package with the owner's Racket rights (files,
  network, `subprocess`, the namespace of his init files), which nothing the core checks
  can take back; R10's "acts for the guarded package" holds only for the requests it sends.
  A Lisp command marked as evaluating (`mark_evaluates`) MUST be refused to every principal
  but the owner by the core itself (R17.1), not only by the runtime's
  `for-a-lisp-command?`.
- **R62** *A chain of two guarded packages is held to both.* When package *Q*'s code makes
  a request inside an invoke that runs for another principal *P* (a Lisp command of *Q*'s
  that *P* ran, R10; *Q*'s function that *P*'s command called), the request MUST be allowed
  only when it would be allowed to *P* and to *Q*: neither borrows the other's grants. *P*
  MUST NOT be able to run *Q*'s command with arguments of its choosing and have *Q*'s
  `file`, `process`, `page` or command grants used for them, and *Q*'s library code that
  *P* calls MUST NOT use *P*'s.
- **R63** *`(unknown)` holds nothing.* `(unknown)` is the principal of what no one can be
  shown to have made; it MUST NOT hold anything that would let one package's request pass
  as another's: the owner MUST NOT be asked for a grant of `(unknown)` (no question names
  it; R19's question, the file worker's, the process choke point's and the guards'
  `access-refused` included), no grant to it MUST be kept or used, and no command, mode,
  setting, face, keymap, hook, timer or advice MUST be defined as `(unknown)`'s. What it
  keeps is a guarded package's ungranted share (R44): the commands that only edit, the
  buffers' text, prompts within R36. The inversion's "which has no rights" is to be read
  so.
- **R64** *Every request kind is decided at the one decision point.* Each message kind the
  runtime sends that acts for someone MUST name its package and MUST be decided by
  `principal_of`, `create-buffer` and `subscribe` included; R5 MUST apply to every package
  a request names (a `subscribe`'s too). A buffer made for a principal other than the
  owner MUST NOT be shown in a window (`show`) except from that principal's own command
  started by the owner's key, and never from a hook's function, a timer, a process callback
  or a thread, nor while the owner has typed a key in the last `QUESTION_DELAY` (as R36
  holds prompts), so that keys the owner meant for his buffer do not land in a package's
  buffer that the package then reads.
- **R65** *An ended invoke proves nothing, for every request kind.* R40 and R57 MUST hold
  for every message that names an invoke: `bind-key`, `unbind-key`, `label-key`,
  `advise`, `process-send`, `process-close`, `process-kill` and `file` naming an invoke
  that has ended MUST be refused (`not-running`), not decided by the package they name.
- **R66** *Work the owner's code leaves inside another principal's chain is that
  principal's* (D31, made a rule). A hook function added, a timer started, a thread or a
  process (with its callbacks) started, a setting watcher or advice added by the owner's
  code while it runs for *P* (R10) MUST run, whenever it runs later, for *P*: the runtime
  records the chain's principal with what it registers, and the host decides the later
  requests by it, as R49 has the core carry the principal of what it defers. Otherwise a
  guarded package that runs one of the owner's commands with arguments of its choosing
  leaves the owner's code to act on them later with the owner's rights.
- **R67** *A preview reads the file it checked.* R58's check and the preview's read MUST
  be one: the preview MUST open the resolved path R58 allowed without following a link in
  its last component (R32), or open it component by component from the granted directory,
  because the opener drives the preview's refreshes at will (each batch it sends to its own
  prompt is one) and so can retry a link swap in a directory it may write until it wins.
- **R68** *A package defines only settings that are its own.* `define-setting` (a
  `defcustom`) from a package other than the owner's MUST be refused for a name that is a
  setting of edom's core, a native package's, or one another file defined and has not
  given up (not stale), whatever the package's kind: an Elisp library keeps the names its
  library gave it only where those names are free. Becoming a setting's definer is what
  makes it the package's to read and set (R59, R44), so taking over a defined name would
  hand the package the owner's value and the power to change what his code or the core
  does with it.

### One principal per connection (SEC-0168 step 1, 2026-11-25)

The permission model review (docs/design/permission-model-review.md, §4(d), §5.1 step 1)
found the principal of a request reconstructed at each boundary from a name written by the
process that also runs the code being judged. Step 1 makes it a fact of the connection: the
owner's runtime holds only his code, every other principal speaks on a connection of its
own, and the host takes the principal from the connection. The rules R5, R7, R9, R53 and
R57 still hold for the sandbox's connection; for the owner's they are replaced by R69 and
R70, and remote control's `eval` (R8, R13, R14, R15's `eval` cases) by R71.

- **R69** *Connection identity (P1).* The principal of every request the host serves MUST
  be determined by the connection it arrived on: on the owner's runtime's connection it is
  the owner's, except that the owner's code running in an invoke another principal began
  (the host's own record of that invoke, R10) is held to that principal, and that a `chain`
  the owner's code sends holds it to less (R66), never to more; on the sandbox's connection
  it is the package the runtime names among those the sandbox holds, else the principal of
  the live invoke it names, else `(unknown)` (R53, R57), never the owner; on remote
  control's eval runtime's connection it is `remote-control`, whatever the request names. A
  package name the owner's runtime writes that would be a guarded principal (a package the
  sandbox holds, remote control, a name the host did not load, `(unknown)`) MUST be refused
  (`effect-denied`, "the owner's runtime holds only the owner's code") before anything of
  the request is served, on every path: it is a claim that connection cannot make (R70).
  The `package` field of the owner's runtime's requests is then a label (describe-key, the
  registry), not an identity. No request MUST be made for the owner because of a name
  written on it, the end of a window, or the absence of a field.
- **R70** *No guarded code with the owner (P2).* The owner's runtime MUST load no guarded
  code: no `--package` file (the host never passes one to it, and the runtime, when not
  `--sandboxed`, refuses one and says so on stderr); with `load-package` (protocol 12) only
  a package whose content the owner approved to run as him (R72), which it then loads
  unguarded, as his; with `elisp-package` only a library he approved (R72), checked file by
  file as it is read. Every other package runs in the sandbox ([broker](broker.md#R62)),
  a `#:load-path` package included (its files, as the owner trusted them, copied into the
  sandbox's own directory, each checked against its digest), or, in a run with no sandbox,
  does not run, the echo area saying why and how to approve it. What an init file itself
  loads with Racket's `require` or Elisp's `load` is its own act, the owner's code, and is
  not checked: a guard there would bind nothing the init file could not undo. Remote
  control's code never runs there (R71).
- **R71** *Remote control's eval has a runtime of its own.* `eval` MUST run in a runtime
  sandboxed as the guarded packages' runtime is (its own Seatbelt profile and data
  directory beside the sandbox's, its own connection, its requests, handlers and invokes
  numbered from 2^41), started only at the first `eval` a client is allowed (so never
  while `eval` is not in `remote-control-methods`, the default), loading nothing but
  edom's own `init/remote-control` module. On its connection every request MUST be
  `remote-control`'s (R69), and it MUST NOT define anything but `remote-control-eval`,
  bind, label or unbind a key, subscribe to a hook, advise, or declare a package, a
  setting, a mode or a face (`effect-denied`). A session that cannot run one (no sandbox,
  `sandbox-exec` refusing) MUST answer `eval` with an error and never run it in the
  owner's runtime. The owner's runtime does not load `init/remote-control`.
- **R72** *Owner libraries, approved by content.* A library runs as the owner only once he
  has approved its exact content:
  1. Its content is a file library's one file, or every file below a directory library
     but `.git` (as a `#:load-path` package's content is read); its hash is
     `sha256:` of the listing of each file's SHA-256 and path, so a directory approved is
     the same content the package store trusts. Its name is its main file's without
     `.el`, its version that file's `Version:` (or `Package-Version:`) header.
  2. The question is asked only in an owner-only prompt, between commands, never while
     keys are pending, and names the library, its version, its file and its short hash:
     "Run the Elisp library dash 2.19.1 as you, with all your rights? ~/x/dash.el,
     sha256:1a2b3c4d5e6f." `yes` approves it; `no`, or leaving the prompt, does not, until
     edom quits. The owner's runtime may cause it to be asked (an init file loading a
     library), never answer it (P12).
  3. Another content is another library: a changed file is asked about again, and is not
     loaded meanwhile.
  4. Approvals MUST be kept in a file of their own, one per line
     (`NAME<TAB>VERSION<TAB>HASH<TAB>PATH`), sealed from its first write as the grants
     file is and read only once the seal is settled; until then nothing is approved and
     a library the owner's runtime asks about waits (the handshake ends so the window
     opens). A line this build does not read MUST be kept as it is when the file is
     written again; what another edom wrote since this one read it MUST be kept, and what
     this one removed stays removed; each write keeps backups; a file that does not read is
     moved aside (not written over) and nothing is approved until the owner approves
     again; with no key this run the file is neither read nor written.
  5. `approve-library`, `unapprove-library` and `list-approved-libraries` are the owner's
     ways to change and see them; the first two are owner-only commands (R35).
  6. The runtime MUST check each file an owner library reads, while it loads, against the
     digests the approval answered, from the bytes it then evaluates; a file not among
     them, or changed, is refused and the library is not loaded.

### A runtime per package with powers (SEC-0168 step 2, 2026-11-26)

Step 1 made the owner's runtime his alone; the sandbox still held every fetched package,
and the name a request carried there was written by a process that also ran every other
fetched package's code ([broker](broker.md) D27). Step 2 gives each package that holds a
power a sandboxed runtime of its own, so that its identity is its connection; the packages
without powers share one, and hold nothing there worth signing as (review §5.1 step 2,
invariant P11). SEC-0170.

- **R73** *Grants per process (P11).* A power is a grant of `process`, `file`, `net` or
  `page` (`GrantKind::is_power`); `code` (trust in a package's content) and `command` grants
  are not. A guarded package that holds a power, for good or for one use, or whose
  `use-package` declaration names a kind of power in `#:grants`, MUST run in a sandboxed
  runtime of its own ([`Role::Powered`]), with its own data directory and its own span of
  2^36 ids (from 2^42, a slot never given twice in a session, so that an id a runtime that
  ended handed out names no other); every other guarded package MAY share one sandboxed
  runtime with the others. Placement is decided when the package loads
  (`lisp-host/src/session.rs::homes`), from the grants the core holds then.
  1. **Connection identity.** On a powered runtime's connection every request MUST be its
     package's, whatever the request names and whichever invoke it names; a request that
     names any package that runtime does not hold (another package, the owner's init file)
     MUST be refused `effect-denied` ("the runtime of P holds only that package") before
     anything of it is served, as a claim the connection cannot make (R69). The live invoke
     a request names holds it to less through the chain (R62): an invoke another principal
     began adds that principal, never replaces the package.
  2. **Nothing held while shared.** A package that shares a runtime MUST hold no power, in
     every check of the core (programs, brokered files, the brokered network, pages), what
     ever was granted to it (`Grants::set_shared`): edits, queries and commands it is allowed
     remain. A power granted to it while it shares MUST NOT be used before it next loads, and
     the echo area MUST say so ("P holds a power now: it moves to a sandboxed runtime of its
     own when it next loads (restart-lisp); until then it shares one and may not use it");
     the owner is not asked again about a grant it holds already. At its next load (the
     next start, `restart-lisp`, `reload-init`) it is placed in a runtime of its own.
  3. **Its libraries go with it.** The packages a package with powers needs (its
     manifest's dependencies, directly or through others) MUST load in its runtime too, as
     its code: their requests there are the package's. Each such package is itself where it
     would be on its own (its own runtime if it holds powers, else the shared one if the
     owner declared it or a package there needs it, else the first runtime that needs it);
     the copies' `package-loaded` answers nothing (the load is answered where it is
     itself). A library the owner approved (R72) runs as him in his runtime and as each
     powered package's code in its runtime.
  4. **Lazy, and none for the owner's config.** No runtime of a package with powers MUST
     start before that package (or one that needs it) loads: `use-package`'s loads start
     theirs on demand (as [broker](broker.md#R62) for the shared one), `--package` files
     start theirs once the owner's runtime is ready (which `--package` file holds a power is
     the editor's to say). A configuration that loads only native packages starts none.
  5. **Routing.** Invokes, hooks' runs, timers, prompts' answers, process output and ends,
     grants and the settings a package defined MUST go to the runtime that holds the
     package, by the ids each runtime numbers from its base and the host's record of what
     it defined and started; a `run-command` of another runtime's command is forwarded and
     answered as before (SEC-0150), held to the chain it was made in. A runtime that ends
     MUST be said once ("The runtime of P stopped ..."), its commands fail `lisp-dead`, the
     forwards it asked for are cancelled in the others ([broker](broker.md#R72)), and no
     other runtime ends with it; nothing restarts it but `restart-lisp` and `reload-init`.
- **R74** *A cap on runtimes (`sandbox-max-runtimes`).* At most `sandbox-max-runtimes`
  (an integer setting of the core, default 4, at least 1) runtimes of packages with powers
  MUST be starting or running at once. A package with powers that would start one more MUST
  wait to load, its echo area saying so once ("P waits to load: N packages with powers
  already run in runtimes of their own (sandbox-max-runtimes); it starts when one ends or
  the setting is raised"); it starts as soon as one ends or the setting is raised. It MUST
  NOT be loaded in the shared runtime, nor beside another package, to fit, and no runtime is
  stopped to make room.

### A typed principal in the core (SEC-0168 step 3, 2026-11-26, SEC-0171)

- **R75** *Owner proof* (P3). A request MUST be the owner's only through a
  `Principal::Owner(OwnerProof)`, and an `OwnerProof` MUST be made only by the front end's
  input events (a key, an input method's commit, a click, a menu's command: the core's
  `handle_key`, `run_command` and `menu_command` when no request is being served) and by
  the Lisp host for requests on the owner's runtime's connection
  (`OwnerProof::owner_runtime`). The front end's proof is made by a function private to
  one module (`core/src/principal/who.rs`), so no other code compiles that makes one; the
  runtime's door is public and its callers are checked. No default, `None`, absence of a
  field, end of a window or idle state yields one: between requests the core's principal
  is edom's own (`Principal::Core("edom")`), which holds the owner's rights but R80's.
- **R76** *Deferred work carries its principal* (P4, R49 made a type). Every queued piece
  of work MUST hold a `Principal` field with no default, set when it is queued from the
  request that queued it, and MUST run under exactly that principal: a prompt (its
  opener; an owner's prompt or a question only he answers acts as the owner who accepted
  it), a use-package lazy call, the keys a keymap wait kept and the replay of them, a
  mode body, a keyboard macro's playback and the keys typed while it plays, a `.` and
  `:normal` replay, an invoke (`RemoteInvocation::principal`, which the host keeps as the
  invoke's `started_by`), helia's command waiting for trust (through the package API's
  `Ed::principal` and `Ed::run_command_as`), and remote control's request (R82). Work the
  owner queued runs as his proof read again (R81).
- **R77** *Path independence* (P5). For a given principal, chain, request kind and
  object, `Editor::decide` MUST answer the same whatever path delivered the request: a
  key, an invoke, a hook's run, a timer, a prompt's action, a macro's playback, `.`, a
  lazy call, a keymap wait's replay, a mode body, remote control's request. A path
  changes only the principal it delivers, by R76 and R81, never the decision for it.
- **R78** *One decision point* (P7). Every question "may this request do this" that the
  core asks MUST be answered by `Editor::decide(request, kind)`, whose `RequestKind` has
  one variant per question (a native command, a Lisp command, a playback's command, a
  command in a prompt, accepting a prompt, answering the owner's question, a batch, an
  edit of an owner-only buffer, a prompt's opening, a query, a setting set locally, a
  preview's read of a file, copying a page, the pasteboard, macros, evaluation, keeping
  typed input as the owner's, releasing remote control's hold) and is matched with no
  wildcard arm. No other function MUST read the request's
  principal to allow something; the allow-lists (`EDITS_ONLY`, `FILE_COMMANDS`, the
  owner-only lists) are data it reads.
- **R79** *Unknown holds nothing* (P9). `Principal::Unknown` MUST have no grant name: it
  holds no grant, a grant made to `(unknown)` is not kept (R63), it is never asked about,
  and every decision that needs a grant refuses it.
- **R80** *Owner-only decisions need a front-end event* (P12). Changing what the owner
  trusts and granted (`trust-directory`, `untrust-directory`, `revoke-grant`,
  `package-trust`, `approve-library`, `unapprove-library`), quitting, restarting and
  reloading, restoring and clearing (R56, browser R206) MUST be allowed only to a request
  whose principal is `Owner` with a proof a front-end event made (R75), at any depth below
  it (a Lisp command his key ran, the command his menu ran). The owner's runtime alone
  (an init file, a timer, a hook) MUST NOT: his init file may ask, not answer
  (`use-package-declare` asks, and is allowed). Nor edom by itself, nor the owner's keys
  read again.
- **R81** *Read again is not typed now* (grants-trust R48). A key or command of the
  owner's that edom reads again later (a macro's playback, `.`, `:normal`, the keys a
  keymap wait kept, a lazy call, a mode body, a parked command rerun) MUST run as the
  owner with his proof replayed (`OwnerProof::replayed`): it is his for every decision but
  R80 and grants-trust R47, which it does not satisfy. Another principal's work read again
  stays that principal's.
- **R82** *Remote control's request is carried, not a window* (remote-control D12, D28).
  Remote control's work MUST run as `Principal::RemoteControl(Some(serial))` of the
  request it serves, set when the session serves it (`remote_control_serve`) and carried
  by whatever it queues; the owner's yes for that request (`approved`) and its `cancel`
  MUST be read from that serial, never from what is served now. A held buffer `open` made
  current MUST stay held through a key read less than the question delay after
  (remote-control R117): the key's proof records when it was read.

### Handles for high-value objects (SEC-0168 step 4, 2026-11-26, SEC-0172)

- **R83** *Programs are decided for the typed principal* (P7, P8; D42). A program a
  runtime asks the core to start MUST be decided by `Editor::decide`'s `StartProgram`
  kind for the request's typed principal and its chain, before the choke point: the
  owner's code (any request his runtime's connection makes, R69) holds every program as a
  whole, whichever of his files asks, and is held only to the trust of the directory whose
  code the program would run (`runs_code_from`, at the choke point, as for everyone); a
  guarded principal, and every principal of its chain, only through a `process` grant that
  covers the program with these arguments ([grants-trust](grants-trust.md#R57)); nobody
  and a page never. The choke point is told the owner as `process::Principal::Owner`,
  which only the Lisp host names for a request `decide` found to be the owner's.
- **R84** *A setting is its definer's handle, from its making* (P8; D40 generalised). A
  setting defined from Lisp MUST be reachable as a principal's own (to read it, set it,
  have its value sent, R59, R68) only by the principal whose file made it. A reload
  (`reload-init`), which leaves every Lisp-defined setting to be defined again, MUST NOT
  open it to another: a guarded file that defines the name while it waits is refused
  ("defined already, by FILE, which defines it again when it loads") unless it is of the
  definer's own package; the owner's files may define his again.
- **R85** *A command grant is a handle on a definition* (P8; D33 by construction). A
  `command` grant (R61) MUST be a handle on the owner's command as the file that defined it
  when the grant was first used: while the same file defines it, the principal runs it;
  once another file defines the name, the grant is taken back, the run refused ("the
  command you allowed it is now defined by FILE") and the owner asked again.
- **R86** *Handles for high-value objects* (P8). A principal other than the owner MUST
  reach a file or directory, a program, a network host, a page, the owner's commands and
  his settings only through a handle it was given, by a grant the owner made or by his
  pick ([grants-trust](grants-trust.md#R58)), and a name it supplies MUST be resolved only
  within its own handles: a granted directory's descriptor
  ([broker](broker.md#R80)), a program grant with its arguments (R83), the site a page was
  committed from ([browser-security](../web/browser-security.md#R55)), a command grant's
  definition (R85), a setting's maker (R84). A handle used by another principal is refused
  (handles are kept by the grant, and a grant names its principal); a handle taken back
  stops working by its name as by its handle; a link swapped under a directory handle is
  not followed. The decide matrix (`core/tests/decide_matrix.rs`) and the connection matrix
  (`lisp-host/src/connection_matrix_tests.rs`) hold a cell for each.

### The eleventh pass (2026-11-26): the model attacked

- **R87** *A package with powers runs only in its own runtime* (P1, P11; broker D27
  reopened). A package that holds or declares a power (a `process`, `file`, `net` or
  `page` grant) MUST NOT be loaded, as itself or as a copy for a package that needs it, in
  any runtime but its own: a powerless package that needs it is placed with it or refused.
  A power MUST be decided for the connection the request came on: a request naming a
  package with powers is that package's only on that package's own (`Role::Powered`)
  connection, and on any other its powers are refused whatever the grants' shared flag
  says. A package's name accepted on a connection MUST be one the host placed there as
  itself, never one it holds only as a copy.
- **R88** *Deferred work keeps its chain* (P4, P6). What R76 queues MUST carry the whole
  request that queued it, principal and chain, and run held to every principal of that
  chain: a prompt's opener is a request, not a principal, so its action, its preview and a
  pick in it are decided for the opener's chain; likewise a lazy call, a keymap wait's
  replay and a mode body. A package that runs another's command gains nothing through what
  that command defers.
- **R89** *An owner question is answered by when the key was read* (P12; grants-trust
  R27, R46). A key MUST answer an owner-only question, accept a pick (grants-trust R58) or
  release a hold only if the front end read it at or after the question became visible plus
  the question delay, measured on one clock: the proof carries the time the front end read
  the key (`read_at`), and a key held back (a macro's typeahead, a stall of the editor's
  thread) keeps that time, not the time it is handled.
- **R90** *No gate outside `decide`* (P7). The owner's-key effect (`owner_key`: the
  typed-ahead guard of a prompt, ssh's questions on a remote connect), a powerbox pick,
  remote control's command grants and a page's questions MUST be `RequestKind`s of
  `Editor::decide`, derived from the request's principal and proof, never from an ambient
  flag that stays set while another principal's command is served.
- **R91** *A front-end proof lasts its event* (P3, P12). An `OwnerProof` an input event
  made MUST satisfy R80 only for the work that event does directly (its command and the
  commands that command runs while it runs); a background invoke, a thread or callback the
  owner's runtime starts in it, and an approved library's code on its call path MUST hold
  the proof replayed (R81). `Ed::run_command_as` MUST replay an owner's proof it is given.
  The proof MUST be made only by the front end's events of the app, not by `--script`'s
  feeding (grants-trust R47) unless the run was started with `--script-answers`.
- **R92** *Principals' names are reserved* (P9). No package, store entry or Lisp file
  MUST be named `remote-control`, `(unknown)`, `edom` or any other name
  `Principal::named` reads as a principal other than a package; `store::valid_name` and
  `use-package` refuse them whatever native package is enabled.
- **R93** *An approved library is checked at every read* (P2; R72.6 widened). Every Elisp
  file the owner's runtime reads from an approved library's directory, at any time (an
  autoload firing, a `require` or `load` in a function body, a `with-eval-after-load`
  body), MUST be one of the approved files with its approved digest, checked against the
  bytes then evaluated; an approved directory is registered as a store directory is. A
  relative `load` in the owner's runtime MUST NOT be tried against its current directory.

### Past findings, and the rule that states each in general

| Finding | Rule (general form) |
|---|---|
| C1 values printed outside the guard (round 1) | broker R27, R28; R44 here |
| C2 `runtime/unix-socket` requireable (round 1) | broker R29; terminals R164 |
| H1 `fset` of the owner's functions (round 1) | R44 (SEC-0084, SEC-0092) |
| Grant prompts answered by typed-ahead keys (round 1) | grants-trust R27, R46, R47 |
| `always` kept for remote control (round 1) | remote-control R102; grants-trust R37 |
| Remote control's deny-list of 7 evaluators (round 1) | R17.1 (by property) |
| Racket started without `-U` (round 1) | broker R21 |
| The guard did not resolve links; store hashed then read (round 1) | broker R24, R32, R41, R42 |
| ptyd and the edit server by uid only (round 1) | R47; terminals (SEC-0083); remote-control (SEC-0111) |
| A guarded package ran anything native by declaring `external` (round 2, SEC-0091) | R12, R17 at every depth |
| `exit-minibuffer` accepted any prompt (round 2, SEC-0091) | R17.2, R24 |
| Plumber, advice names, mutable identity (round 2, SEC-0090) | broker R26, R28 |
| Shared Elisp data (round 2, SEC-0092) | R44 (guard-only) |
| A secret prompt read by queries (SEC-0093) | R28 |
| A timer of another's function (SEC-0094) | R29, R31, R37 |
| H1 round 3: lambda lists in hooks ran as the owner | R44 (SEC-0105, guard-only) |
| H2 round 3: `open` started project code | R45; remote-control R98 to R100; broker R11 step 1 |
| H3 round 3: kills to the pasteboard | R33 (every principal, not only remote control) |
| M1 round 3: guarded faces | R44 (SEC-0106) |
| M2 round 3: input method in secret prompts | the input specification (SEC-0107) |
| M3 round 3: remote keys into the owner's prompt | R45; remote-control (SEC-0104) |
| M4 round 3: `open`'s errors an oracle | remote-control (one error for every failure) |
| M5 round 3: no server-side method scope | remote-control (`remote-control-methods`) |
| M6 round 3: FIFO swapped before read | files R12 |
| Planted grants file (spec) | grants-trust R18, R43 |
| Unsealed trust file (spec) | grants-trust R25, R31, R43 |
| Package-chosen `PATH`/`DYLD` (spec) | broker R38 (an allow-list, not a deny-list) |
| The edit server without a token (spec) | R47; SEC-0111 |
| `open`'s partial hold (spec) | remote-control R98, R99 (every feature) |
| ptyd relays carry the token (spec) | broker R39; terminals |
| `once` lasting a session (spec) | grants-trust R7, R38 |
| Process-group kill (spec) | processes R61; terminals |

## 5. State and persistence

In memory only: `Editor::owner_packages`, `Editor::acting`, `Editor::acting_class`,
`Editor::edits_only`, `Editor::evaluators`, `MinibufferState::opened_by` and
`accepted_opener`, the host's per-invoke `Live::principal`. Nothing is written to disk.

## 6. Errors

| Kind | Message (shape) | When |
|---|---|---|
| `effect-denied` | "P may not run NAME: it evaluates code with the owner's rights" | R17.1 |
| `effect-denied` | "P may not run NAME: it accepts a prompt P did not open" | R17.2 |
| `effect-denied` | "P may not accept a prompt it did not open" | R24 |
| `effect-denied` | "P may not run NAME: code that is not the owner's runs only ..." | R17.7 |
| `effect-denied` | "remote control may not run NAME without your yes for it" | R19 |
| `not-granted` | "P may not run NAME on PATH: the owner has not allowed it to read/write files in DIR (the owner was asked)" | R19 |
| `not-granted` | "package-set: only the owner sets the settings of a package other than the code's own: not package P" | R17.4 |
| `effect-denied` | "NAME is external, and the Lisp command that ran the command that runs it is declared CLASS" | R21 |
| `effect-denied` | "C is declared X and may not run NAME, which is Y" | R22 |
| `effect-denied` | "Only a key typed by the owner answers this question" | R26 |
| `effect-denied` | "The minibuffer holds a question only the owner answers: Lisp may not change it" | R27 |
| `effect-denied` | "this buffer holds a secret being typed: ..." | R28 |
| `effect-denied` | "P is not an init file and may not run NAME while loading" | R16 |
| `too-deep` | "NAME would be Lisp command number N in a chain of run-command; the limit is 8" | a ninth nested Lisp command |
| `effect-denied` | "P may not run NAME: only the owner changes what is trusted and granted" | R35 |
| `busy` | "P opened more prompts than the owner can answer; try again later" | R36 |
| `effect-denied` | "P has 100 timers" | R37 |
| `unknown-invoke` | "invoke N has ended" | R40 |

## 7. Security

This file is the security boundary between the owner and code that is not the owner's. The
untrusted inputs are: the runtime's `package` claims (bounded by R5 and R9: a claim can
choose among guarded principals or name none, never drop one); a guarded package's choice
of commands and arguments (bounded by R17); a remote client's requests (R13, R20). The
Racket-side guard that keeps one guarded package from claiming another's name (R7) is
in-process and best-effort ([broker](broker.md#R26)); with the sandbox, a fetched package's
claim reaches only the principals its runtime holds (R53), and an escape of the guard there
is held by the OS ([broker](broker.md#R67)).

Each attacker of the threat model has its rule set in R41 to R47, with the choke point and
the test of each property, and the properties only the in-process guard holds marked
**guard-only**. Every past finding is mapped to the rule that states it in general (the
table after R47).

## 8. Performance

`principal_may_run` runs once per native command while a principal acts: a hash lookup
(`EDITS_ONLY` is a `OnceLock<HashSet>`) and, for file commands, one `canonicalize` per
path component missing. No bench measures it.

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | unchecked (no test spawns a host and reads `owner_packages`) |
| R2 | `core/tests/principals.rs::other_commands_are_refused_and_the_owners_run` (set owner), edom-helia's a_fetched_packages_code_cannot_name_a_program_and_the_owners_can; the unset case unchecked |
| R3 | as R2 |
| R4 | edom-lsp's a_core_feature_runs_only_its_own_programs |
| R5 | `lisp-host/src/host.rs::package_tests::a_package_name_the_host_did_not_load_is_unknown` |
| R6 | `tests/integration/tests/processes.rs::describe_key_names_the_package_that_defined_a_command`, `core/tests/grants.rs::describe_key_says_when_a_command_claims_another_file` |
| R7 | `lisp/runtime/tests/package-test.rkt` "a package cannot use ffi/unsafe or claim to be another package" |
| R8 | `core/tests/principals.rs` (`Who::PackageCommand`, `Who::RemoteControl`) through `run_command_for_invoke_by`; the host's choice unchecked |
| R9 | `core/tests/principals.rs` (`Who::PackageTimer`, `Who::RemoteEval` pass the principal); the host's `request_principal` unchecked |
| R10 | unchecked |
| R11 | `core/tests/principals.rs::a_timer_runs_only_its_starters_own_function` |
| R12 | `core/tests/principals.rs::programs_need_a_process_grant_whichever_feature_starts_them` |
| R13 | `core/tests/principals.rs` (`Who::RemoteControl`) |
| R14 | `lisp/init/tests/remote-control-test.rkt` "values are printed as the REPL prints them, ..." (indirectly) |
| R15 | `tests/integration/tests/processes.rs::a_command_that_is_not_external_cannot_start_a_program`, `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it` |
| R16 | unchecked |
| R17 | `core/tests/principals.rs::other_commands_are_refused_and_the_owners_run`, `::a_guarded_package_sets_only_its_own_settings`, `tests/integration/tests/remote_control.rs` (a `local` command declared as evaluating, SEC-0088) |
| R18 | `core/src/principal/mod.rs::every_command_that_only_edits_is_defined_and_not_external`, `core/src/principal/mod.rs::no_command_that_only_edits_yanks_pastes_or_copies` |
| R19 | `core/tests/principals.rs::writing_files_needs_the_owners_grant`, `::reading_files_needs_the_owners_grant_and_the_owner_is_asked`, `core/src/principal/mod.rs::a_link_is_followed_as_far_as_the_path_exists`, `core/tests/principals.rs::a_once_file_grant_is_one_command_run` |
| R20 | `tests/integration/tests/remote_control.rs::an_external_command_waits_for_the_owner` |
| R21 | `core/tests/principals.rs::the_ex_command_line_takes_the_class_of_what_it_runs` |
| R22 | `core/tests/grants.rs::lisp_cannot_edit_an_owner_question` (the minibuffer part); the class part unchecked here |
| R23 | `core/tests/principals.rs::only_the_principal_that_opened_a_prompt_accepts_it_and_its_action_runs_as_that_one` |
| R24 | as R23; `core/tests/principals.rs::a_guarded_package_changes_none_of_a_prompt_it_did_not_open` (changing, not only accepting) |
| R25 | as R23 |
| R26 | `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it` |
| R27 | `core/tests/grants.rs::lisp_cannot_edit_an_owner_question` (text insert only; tree operations unchecked) |
| R28 | `core/tests/principals.rs::a_secret_being_typed_is_read_by_nobody`, `::a_secrets_length_and_timing_reach_nobody` (R90 over R28, D20) |
| R29 | `core/tests/principals.rs::a_timer_runs_only_its_starters_own_function`; the check when due unchecked |
| R30 | `core/src/net.rs::a_page_reaches_what_its_principal_may`, `webview/src/guard.rs` tests |
| R31 | `core/src/timers.rs::tests::a_repeat_is_at_least_the_minimum_and_timers_are_capped` |
| R32 | unchecked (`core/tests/principals.rs::reading_files_needs_the_owners_grant_and_the_owner_is_asked` checks the grant, not the file opened) |
| R33 | `tests/integration/tests/remote_control.rs::what_a_client_kills_stays_off_the_pasteboard` (remote control), `core/tests/principals.rs::a_guarded_principals_kills_stay_off_the_pasteboard_and_join_no_one_elses` (guarded packages, their timers, remote control's `eval`) |
| R34 | `core/tests/principals.rs::a_guarded_principal_sets_nothing_in_a_secret_prompts_buffer` (`setq-local`) |
| R35 | unchecked |
| R36 | `core/tests/principals.rs::a_guarded_package_opens_at_most_five_prompts_in_ten_seconds` (the 5 in 10 s; none while the owner types: keys typed ahead are ignored instead, minibuffer R76) |
| R37 | `core/src/timers.rs::tests::a_repeat_is_at_least_the_minimum_and_timers_are_capped` (the 1000 in all), `core/tests/principals.rs::a_guarded_package_holds_at_most_a_hundred_timers` |
| R38 | `core/tests/principals.rs::only_the_principal_that_opened_a_prompt_accepts_it_and_its_action_runs_as_that_one` (a prompt's action); the rest unchecked |
| R39 | `core/tests/principals.rs::an_unset_owner_set_makes_no_package_the_owners` |
| R40 | `lisp-host/tests/fake_peer.rs::a_batch_of_an_ended_invoke_is_refused` (an `ops` batch) |
| R41 to R47 | each property's test is named in its table; those marked untested there are untested |
| R48 | `lisp-host/src/host.rs::principal_tests::a_binding_inside_an_invoke_is_made_for_the_invokes_principal` |
| R49 | `core/tests/use_package.rs::a_stub_another_principal_ran_runs_its_command_for_that_principal`, `core/tests/principals.rs::keys_pending_for_one_principal_do_not_complete_with_anothers` (R49.1, R49.2; R49.3 unchecked) |
| R44 | `core/tests/principals.rs::a_buffer_of_the_owners_edits_takes_none_of_another_principals` (the owner-only-edits buffers) |
| R50 | unchecked (second pass, 2026-11-21) |
| R51 | `core/tests/principals.rs::undo_and_redo_by_another_principal_leave_an_owner_only_buffer_alone` |
| R52 | unchecked (third pass, 2026-11-22) |
| R53 | `lisp-host/src/host.rs::sandbox_tests::the_sandbox_names_only_its_own_packages_and_ids`, `::a_run_command_of_the_other_runtimes_command_runs_there` |
| R54 | `lisp-host/src/host.rs::sandbox_tests::a_sandbox_query_with_no_live_invoke_is_not_the_owners`, `lisp/runtime/tests/protocol3-test.rkt::"the buffer backend's queries name the invoke that reads"` |
| R55 | `core/tests/principals.rs::another_principals_edit_does_not_join_the_owners_held_undo_step` |
| R56 | `core/tests/principals.rs::only_the_owner_puts_back_an_earlier_copy_of_his_kept_state` |
| R57 | `lisp-host/src/host.rs::principal_tests::in_the_owners_runtime_only_a_proven_request_is_the_owners`, `::a_query_for_an_invoke_that_has_ended_is_refused`, `::a_missing_list_of_init_files_allows_only_the_owners_code`, `tests/integration/tests/boundary.rs::a_guarded_packages_hook_and_timer_in_the_owners_runtime_act_as_the_package`, `::a_load_path_packages_hook_acts_as_the_package`, `::a_remote_eval_past_its_budget_is_still_remote_controls`, `lisp/runtime/tests/client-test.rkt::"each batch and query names the package whose code made it"`, `lisp/runtime/tests/package-test.rkt::"a thread a guarded package starts runs as the package"` |
| R58 | `lisp-host/src/host.rs::principal_tests::a_guarded_packages_find_file_preview_reads_nothing_it_may_not` |
| R59 | `lisp-host/src/host.rs::sandbox_tests::the_owners_settings_reach_no_other_principal` |
| R69 | `lisp-host/src/connection_matrix_tests.rs::every_cell_is_decided_by_the_connection_whatever_the_path`, `lisp-host/src/host.rs::principal_tests::in_the_owners_runtime_only_a_proven_request_is_the_owners`, `lisp-host/src/boundary_tests.rs::a_guarded_function_in_the_owners_command_starts_programs_as_itself` |
| R70 | `tests/integration/tests/boundary.rs::the_owners_runtime_loads_no_guarded_package`, `::a_load_path_package_runs_in_the_sandbox_unless_approved`, `lisp-host/tests/spawn.rs::the_owners_runtime_is_given_no_package` |
| R71 | `lisp-host/src/connection_matrix_tests.rs::every_cell_is_decided_by_the_connection_whatever_the_path`, `::the_unreachable_cells_are_refused_by_construction`, `tests/integration/tests/boundary.rs::remote_eval_runs_in_a_sandboxed_runtime_of_its_own` |
| R72 | `core/src/library_approval.rs::tests::a_library_is_its_content_and_another_content_is_another_library`, `::approvals_read_back_and_keep_lines_they_do_not_know`, `::nothing_is_approved_until_the_file_is_read`, `tests/integration/tests/boundary.rs::an_init_files_library_runs_as_the_owner_only_once_approved` |
| R73 | `lisp-host/src/connection_matrix_tests.rs::every_cell_is_decided_by_the_connection_whatever_the_path`, `::the_unreachable_cells_are_refused_by_construction`, `core/src/grants.rs::tests::a_package_sharing_a_runtime_holds_no_power`, `lisp-host/src/session.rs::tests::a_package_granted_a_power_loads_alone_next_time`, `lisp-host/src/route.rs::tests::ids_at_the_base_and_above_are_the_sandboxs`, `lisp-host/src/host.rs::net_tests::a_brokered_fetch_reaches_only_a_granted_host`, `tests/integration/tests/sandbox.rs::each_package_with_powers_runs_in_a_runtime_of_its_own`, `tests/integration/tests/boundary.rs::a_package_cannot_use_a_siblings_grant_through_its_functions` (R73.3, the copies of a package's libraries, unchecked) |
| R74 | `tests/integration/tests/sandbox.rs::past_the_cap_a_package_with_powers_waits_and_says_so` |
| R75 | `core/tests/owner_proof.rs::only_the_lisp_host_proves_the_owners_runtime`, `core/src/principal/who.rs::tests::nothing_but_an_event_or_the_runtime_proves_the_owner` |
| R76 | `core/tests/decide_matrix.rs::every_path_delivers_the_principal_its_work_was_queued_for`, `::a_mode_body_runs_for_whoever_gave_the_mode_read_again` |
| R77 | `core/tests/decide_matrix.rs::every_principal_against_every_request_kind`, `::every_path_delivers_the_principal_its_work_was_queued_for` |
| R78 | `core/tests/decide_matrix.rs::every_principal_against_every_request_kind` (the exhaustive match is the compiler's) |
| R79 | `core/tests/decide_matrix.rs::nobody_is_granted_nothing`, `::every_principal_against_every_request_kind`, `core/src/principal/who.rs::tests::unknown_holds_no_grant_name` |
| R80 | `core/tests/decide_matrix.rs::every_principal_against_every_request_kind`, `lisp-host/src/connection_matrix_tests.rs::every_cell_is_decided_by_the_connection_whatever_the_path` (the owner's runtime may not revoke a grant from a hook's run) |
| R81 | `core/tests/decide_matrix.rs::only_a_key_typed_now_answers_the_owners_question`, `::a_mode_body_runs_for_whoever_gave_the_mode_read_again` |
| R82 | `core/tests/decide_matrix.rs::every_path_delivers_the_principal_its_work_was_queued_for` (the remote-control path), `core/tests/principals.rs::a_key_typed_ahead_of_an_open_does_not_take_the_hold` |

Through the boundary (ninth pass, D28's resolution): the rules below have a test that
sends the request through the Lisp host (`lisp-host/src/testing.rs::GuardedHost`, the
fake runtime behind the real `LispHost`), the real runtime or remote control's socket
(`tests/integration/src/boundary.rs`), besides their tests inside the core:

| Rule | Test through the boundary |
|---|---|
| R8 | `lisp-host/src/boundary_tests.rs::a_guarded_packages_invoke_and_what_it_runs_are_the_packages` |
| R9 | `lisp-host/src/boundary_tests.rs::a_guarded_packages_invoke_and_what_it_runs_are_the_packages` |
| R10 | `lisp-host/src/boundary_tests.rs::a_guarded_packages_invoke_and_what_it_runs_are_the_packages` |
| R11 | `tests/integration/tests/boundary.rs::a_guarded_packages_hook_and_timer_in_the_owners_runtime_act_as_the_package` |
| R12 | `lisp-host/src/boundary_tests.rs::the_owners_commands_are_refused_to_a_guarded_package` |
| R35 | `lisp-host/src/boundary_tests.rs::the_owners_commands_are_refused_to_a_guarded_package` |
| R56 | `lisp-host/src/boundary_tests.rs::the_owners_commands_are_refused_to_a_guarded_package` |
| R13 | `tests/integration/tests/boundary.rs::a_remote_eval_past_its_budget_is_still_remote_controls`, `::a_remote_control_clients_keys_are_not_the_owners` |
| R19 | `lisp-host/src/boundary_tests.rs::a_guarded_packages_file_command_needs_its_grant` |
| R21 | `lisp-host/src/boundary_tests.rs::a_local_command_runs_nothing_external` |
| R22 | `lisp-host/src/boundary_tests.rs::a_local_command_runs_nothing_external` |
| R23 | `lisp-host/src/boundary_tests.rs::a_guarded_package_answers_only_its_own_prompts` |
| R24 | `lisp-host/src/boundary_tests.rs::a_guarded_package_answers_only_its_own_prompts` |
| R26 | `lisp-host/src/boundary_tests.rs::an_owner_only_or_secret_prompt_takes_nothing_from_a_guarded_package` |
| R27 | `lisp-host/src/boundary_tests.rs::an_owner_only_or_secret_prompt_takes_nothing_from_a_guarded_package` |
| R28 | `lisp-host/src/boundary_tests.rs::an_owner_only_or_secret_prompt_takes_nothing_from_a_guarded_package` |
| R39 | `lisp-host/tests/spawn.rs::a_started_host_makes_only_its_init_files_the_owners` |
| R49 (3) | the distribution's a_helia_command_remote_control_ran_does_not_wait_for_trust |

Still to do through the boundary (their tests remain inside the core): R29, R32, R34,
R36, R37, R38 (other than remote control's `eval`), R44, R49 (1, 2, 4), R51, R55.

Tenth pass (2026-11-24), resolved in round 10 (2026-11-25, SEC-0167): each of R60 to R68
has a test through the boundary, seen failing before its fix:

| Rule | Test through the boundary |
|---|---|
| R60 | `lisp-host/src/boundary_tests.rs::a_program_is_started_for_the_requests_principal`, `::a_guarded_function_in_the_owners_command_starts_programs_as_itself`, `tests/integration/tests/boundary.rs::a_guarded_package_starts_no_program_through_the_owners_command` |
| R12 (Lisp half) | `tests/integration/tests/boundary.rs::a_guarded_package_starts_no_program_through_the_owners_command` |
| R61 | `lisp-host/src/boundary_tests.rs::a_guarded_package_runs_the_owners_lisp_commands_only_when_allowed`, `tests/integration/tests/boundary.rs::a_guarded_package_starts_no_program_through_the_owners_command` |
| R62 | `lisp-host/src/boundary_tests.rs::a_chain_of_two_guarded_packages_is_held_to_both` |
| R63 | `lisp-host/src/boundary_tests.rs::unknown_holds_nothing` |
| R64 | `tests/integration/tests/boundary.rs::a_guarded_packages_timer_shows_no_buffer` |
| R65 | `lisp-host/src/boundary_tests.rs::a_request_naming_an_ended_invoke_is_refused_whatever_its_kind` |
| R66 | `tests/integration/tests/boundary.rs::work_the_owners_code_leaves_in_a_guarded_chain_keeps_the_chain` |
| R67 | `lisp-host/src/host.rs::principal_tests::a_guarded_packages_preview_reads_the_file_it_checked` |
| R68 | `lisp-host/src/boundary_tests.rs::a_guarded_elisp_package_takes_over_no_setting` |
| R49 (4) | `core/tests/hooks_modes.rs::a_minor_modes_body_is_the_rest_of_its_command` (inside the core) |
| R83 | `lisp-host/src/connection_matrix_tests.rs::every_cell_is_decided_by_the_connection_whatever_the_path` (the owner's `StartProgram` cells, seen failing first), `core/tests/decide_matrix.rs::every_principal_against_every_request_kind`, `tests/integration/tests/processes.rs::the_owners_init_file_runs_a_program_with_no_grant` |
| R84 | `lisp-host/src/boundary_tests.rs::a_reload_opens_no_owners_setting_to_a_guarded_library` (seen failing first) |
| R85 | `lisp-host/src/boundary_tests.rs::a_command_grant_is_a_handle_on_the_definition_it_was_used_on` (seen failing first) |
| R86 | `core/tests/decide_matrix.rs::every_principal_against_every_request_kind`, `lisp-host/src/connection_matrix_tests.rs::every_cell_is_decided_by_the_connection_whatever_the_path` |
| R87 | `lisp-host/src/connection_matrix_tests.rs::a_copy_of_a_package_with_powers_in_the_shared_sandbox_is_not_that_package` (seen failing first: the copy read A's file) |
| R88 | `lisp-host/src/boundary_tests.rs::a_prompt_opened_in_a_chain_is_accepted_in_that_chain` (seen failing first: P's prompt, opened while P ran for Q, opened P's file), `::a_lisp_command_the_core_starts_in_a_chain_is_invoked_in_that_chain` (seen failing first: P's command was invoked with the chain `[P]` alone), `core/tests/picker_actions.rs::an_exported_line_of_a_prompt_opened_in_a_chain_runs_in_that_chain` (seen failing first: the action ran with no chain), `core/tests/hooks_modes.rs::a_minor_modes_body_is_the_rest_of_its_command` (a mode body keeps its chain; not seen failing: the field is new); a lazy call's chain and a keymap wait's drop are unchecked |
| R89 | `engine/tests/questions.rs::keys_read_before_a_question_do_not_answer_it_however_late_they_are_handled` (seen failing first: keys read as the question appeared and handled 600 ms later answered it); a key held in a macro's typeahead is unchecked |
| R90 | `lisp-host/src/boundary_tests.rs::a_guarded_packages_requests_are_not_the_owners_key` (seen failing first: the package's request saw the owner's key), `tests/integration/tests/remote_control.rs::a_command_grant_is_a_handle_on_its_definition_through_the_socket` (not seen failing: the grant's check was right, only not `decide`'s); in part, see D57 |
| R91 | `packages/api/tests/api.rs::work_run_later_as_the_owner_holds_a_replayed_proof` (seen failing first: the kept key's proof reached the command run later), `core/tests/owner_proof.rs::work_the_core_runs_later_for_the_owner_holds_a_replayed_proof` (seen failing first: `trust-directory` opened for a kept key), `lisp-host/src/boundary_tests.rs::a_background_invoke_does_not_keep_its_keys_proof` (seen failing first: the background invoke ran `trust-directory`), `shell/tests/script_keys.rs::a_scripts_keys_answer_no_question_only_the_owner_answers`, `::a_scripts_command_runs_no_command_kept_for_the_owners_key` (both seen failing first: the script trusted the directory, opened `trust-directory`); in part, see D58 |
| R92 | `core/tests/use_package.rs::the_names_of_principals_are_no_packages` (seen failing first: `remote-control` was declared from a source) |
| R93 | `tests/integration/tests/boundary.rs::an_approved_librarys_later_reads_are_checked_too` (seen failing first: the autoloaded file added after the approval ran as the owner); `lisp/runtime/tests/owner-library-load-test.rkt::"a relative load the library makes later does not run the current directory's file"` (seen failing first: the current directory's `helper.el` ran as the owner), `::"a relative load finds the library's own file, not the current directory's"` (seen failing first) |

R64's typed-key delay is moot as built (a timer's, a hook's, a callback's or a thread's
`show` is refused outright); R67's open does not follow a link in the last component
only, so a directory above it swapped for a link between the check and the open is not
caught (the `openat` walk from the granted directory is not built). Of the rules still to
do through the boundary, R32 (file commands, D6) still has no test: the preview's half
(R67) does.
R29, R34, R36, R37, R49.1, R49.2, R51 and R55 rest on the acting principal that the host
sets with `with_principal` from `principal_of`, the same path R57's boundary tests cover,
so a core test of them misses little; R44's guard-only properties are tested in the real
runtime already, and their risk is an escape of the guard, not the boundary.

Untested (third pass, 2026-11-22): R51, R52 wholly. R44's owner-only-edits test runs
`newline` and a batch, not `undo` or `redo`.

Untested: R48, R49, R50 (second pass) wholly; R1, R10, R16, R32, R34 to R36, R39, R40 wholly; R2 (unset case), R8, R9 (host
side), R27 (tree operations), R29 (when due), R37, R38 in part; and the properties
marked untested in R41 to R47.

### Tests to tag

These tests check a rule above but carry no `// spec: security/principals#Rn` (or
`;; spec:`) comment: `core/tests/principals.rs::other_commands_are_refused_and_the_owners_run`
(R2, R3, R17), `::a_guarded_package_sets_only_its_own_settings` (R17.4),
`::writing_files_needs_the_owners_grant` (R19),
`::reading_files_needs_the_owners_grant_and_the_owner_is_asked` (R19),
`::programs_need_a_process_grant_whichever_feature_starts_them` (R12),
`::the_ex_command_line_takes_the_class_of_what_it_runs` (R21),
`::only_the_principal_that_opened_a_prompt_accepts_it_and_its_action_runs_as_that_one` (R23 to R25, R38),
`::a_timer_runs_only_its_starters_own_function` (R11, R29),
`core/src/principal/mod.rs::every_command_that_only_edits_is_defined_and_not_external` (R18),
`::a_link_is_followed_as_far_as_the_path_exists` (R19),
edom-lsp's a_core_feature_runs_only_its_own_programs (R4),
`::describe_key_says_when_a_command_claims_another_file` (R6),
`::lisp_cannot_edit_an_owner_question` (R22, R27),
`::a_package_is_refused_and_only_a_typed_key_grants_it` (R26),
edom-helia's a_fetched_packages_code_cannot_name_a_program_and_the_owners_can (R2),
`tests/integration/tests/processes.rs::describe_key_names_the_package_that_defined_a_command` (R6),
`::a_command_that_is_not_external_cannot_start_a_program` (R15),
`core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it` (R15),
`tests/integration/tests/remote_control.rs::an_external_command_waits_for_the_owner` (R20),
`core/src/net.rs::a_page_reaches_what_its_principal_may` (R30),
`lisp/runtime/tests/package-test.rkt` "a package cannot use ffi/unsafe or claim to be another package" (R7),
`lisp/init/tests/remote-control-test.rkt` "values are printed as the REPL prints them, ..." (R14).
Tagged already: `core/tests/principals.rs::a_once_file_grant_is_one_command_run` (R19),
`::a_secret_being_typed_is_read_by_nobody` (R28),
`core/src/principal/mod.rs::no_command_that_only_edits_yanks_pastes_or_copies` (R18),
`core/src/timers.rs::tests::a_repeat_is_at_least_the_minimum_and_timers_are_capped` (R31),
`lisp-host/src/host.rs::package_tests::a_package_name_the_host_did_not_load_is_unknown` (R5).

## 10. Divergences

- **D1** SEC-0091 says remote control "at top level, a command off the list (not only an
  `external` one) is asked about, and `pure` ones run". The code lets a guarded *package*
  run no `pure` native command off `EDITS_ONLY` either (R17.7): `pure` is allowed only for
  `remote-control` (R20). Unsure whether intended for packages.
- **D3** R19 for a path from the buffer's file: `real_path` resolves against the editor's
  file system, but the grant question names the *resolved* parent; the Racket guard asks
  about the unresolved parent (`package.rkt` `make-guard` splits `p`, not `r`). The two
  questions for the same file can name different directories.
- **D4** Resolved (leftovers): see D13.
- **D5** Resolved: idle timers are held to `MIN_REPEAT` (R31).
- **D6** R32: `principal_may_use_file` checks the resolved path (`core/src/principal.rs:445`)
  and returns; the command then visits or writes its own argument, resolved again by the
  file system. A link swapped between the two (by a program the package was granted, or by
  its Racket code in a directory granted to it) is followed.
- **D7** Resolved (security round 2): every kill made while a principal other than the
  owner acts (`with_principal`, remote control's commands) is kept off the pasteboard, and
  kills of different principals never join.
- **D8** Resolved (security round 2): `setq-local` for a principal other than the owner
  refuses a concealed buffer and the minibuffer of an owner-only prompt.
- **D9** Resolved (security round 2): see [grants-trust](grants-trust.md) D12.
- **D10** Resolved (security round 2) for the count: a principal other than the owner
  opens at most 5 prompts in 10 s (`busy` past it). A prompt opened by a timer or hook while
  the owner types is not refused but ignores the keys typed as it appears (minibuffer R76).
- **D11** Resolved (security round 2): a principal other than the owner holds at most 100
  timers (`MAX_TIMERS_PER_PRINCIPAL`).
- **D12** Resolved (step 3, SEC-0171): remote control's principal carries its request
  (R82) and every queued work item its principal (R76); nothing reverts to the owner when
  serving ends, since serving is no longer a window. R38's command that goes on runs as
  `RemoteControl(serial)` in its invoke (`started_by`).
- **D13** Resolved (leftovers): an unset set makes no package the owner's
  (`is_owner_package`); only `LispHost::from_stream`, for fake peers, calls
  `Editor::set_every_package_owner_for_tests`;
  `core/tests/principals.rs::an_unset_owner_set_makes_no_package_the_owners`.
- **D14** Resolved (leftovers): a request naming an invoke that has ended is refused
  `not-running`: `run-command`, `read-from-minibuffer`, `create-buffer` and
  `process-start` were already; an `ops` batch is now
  (`lisp-host/tests/fake_peer.rs::a_batch_of_an_ended_invoke_is_refused`).
- **D15** R44: what only the guard holds is marked in R44's table; an escape of the guard
  lets a guarded package name an owner package in a hook's or a timer's request (R9's claim)
  and so run as the owner. The sandbox (SEC-0108) is designed, not used.
- **D16** Resolved (security round 3, SEC-0133), reproduced: `bind-key`, `unbind-key`, `label-key` and `advise` carry the runtime's `invoke`, and inside a live invoke the host takes the request's principal from it (`binding_principal`, as `request_principal` does). Tested: `lisp-host/src/host.rs::principal_tests::a_binding_inside_an_invoke_is_made_for_the_invokes_principal`. As first found: R48, R9: the host decides `bind-key`, `unbind-key` and `label-key` on the
  runtime's package claim alone (`may_bind`, `lisp-host/src/host.rs:302-317`; a request with
  no claim is allowed, `:310-312`), and advice likewise (`:1616`, `lisp_advise`), never on the
  invoke's principal as `request_principal` (`:1222-1235`) does for batches and prompts. So
  an owner's Lisp command that a guarded package runs (R10: it acts for that package) binds
  keys and adds advice as the owner.
- **D17** Resolved (security round 3, SEC-0134), reproduced: `LazyCall` records the acting principal when a stub runs; `run_lazy_call` runs it under that principal and the session keeps it acting until the host has started the Lisp command, whose invoke takes it (`LispHost::invoke`); a lazy call ends no remote-control hold (`set_running_deferred`). Tested: `core/tests/use_package.rs::a_stub_another_principal_ran_runs_its_command_for_that_principal`. As first found: R49.1: `LazyCall` (`core/src/package/use_package.rs:308-317`) records no principal
  and no serving; `run_stub` queues one (`:981-987`) whoever ran the stub, and the session
  runs it after `serve_remote_control`, outside serving and with no acting principal
  (`lisp-host/src/session.rs:355-361`, `:396-399`), so a stub remote control ran (with a yes
  or the `external` capability) has its real command run as the owner's. See
  [remote-control](../platform/remote-control.md) D25, D26 for the hold.
- **D18** Resolved (security round 3, SEC-0134), reproduced: pending keys are one principal's (`pending_principal`): a key of another clears them and any keymap wait, and `KeymapWait` records the principal, whose keys are dropped, not replayed, once the keymap comes. Tested: `core/tests/principals.rs::keys_pending_for_one_principal_do_not_complete_with_anothers`. As first found: R49.2: `KeymapWait` (`core/src/editor.rs:135-141`) records no principal;
  `keymap_arrived` (`:2650-2666`) puts the pending keys, a remote-control client's among
  them, into `replay_keys`, which the session feeds through its key path as the owner's
  (`lisp-host/src/session.rs:401-403`): no R17 check for `remote-control` and no
  remote-control R28 check runs on the command they reach, and each replayed key carries a
  `last_key` ([grants-trust](grants-trust.md) D16).
- **D19** R49.3: helia's `AfterTrust` (`packages/helia/src/lib.rs:228-234`) records no
  principal; `helia_trust_changed` reruns the command as the owner (`:944-955`), whoever ran
  it first (a remote-control request the owner allowed).

- **D20** Settled (security round 3, SEC-0137): R90 holds over R28. Other principals see nothing of a concealed prompt, its length and keystroke timing included: `point`, `point-max`, `rev` and the position queries of a concealed buffer are refused to every Lisp caller, and its change summaries go to nobody. R23's rate limit applies to principals other than the owner only: a secret a guarded package reads is counted, an owner-only question edom opens is not. Tested: `core/tests/principals.rs::a_secrets_length_and_timing_reach_nobody`, `::a_prompt_another_principal_opens_says_whose_it_is`. As first found: (specs disagree) R28 says `point`, `point-max` and `rev` of a concealed buffer are
  answered to every principal; [minibuffer#R90](../input/minibuffer.md#R90) says a
  secret's length and keystroke timing are hidden from every principal but the owner. The
  code follows R28 (`core/src/editor.rs:3052-3054`). Until one is changed, R90 is the
  stronger and is the one to meet; R23's rate-limit exemption for owner-only prompts is
  likewise in tension with [minibuffer#R88](../input/minibuffer.md#R88). The keymap half
  of the secrets rule is [keymaps#R98](../input/keymaps.md#R98).

Third pass (2026-11-22). Checked against the code: D16 (`binding_principal`,
`lisp-host/src/host.rs:332-346`), D17 and D18 hold as resolved. D19 is still open: helia's
`AfterTrust` (`packages/helia/src/lib.rs:243-249`) records no principal and
`helia_trust_changed` reruns it with `run_command_with_args` (`:995-1004`). Commands in a
prompt another principal opened are refused whatever they are (`core/src/editor.rs:1882-1896`),
so `undo` in another's prompt is covered; R51's gap is the owner-only-edits buffers.

- **D21 (security, R51).** Resolved (fourth round): undo and redo check every transaction they would replay with `refuse_others_edit` (`Editor::replay_allowed`), so a guarded package's or remote control's `undo` in magit's rebase list or wgrep's export is refused. As found: `refuse_others_edit` (`core/src/editor.rs:990-1009`) is called
  only by `Editor::edit` (`:3003`) and by batches (`core/src/batch.rs:323`). `undo` and
  `redo` (`core/src/editor.rs:4087-4104`) replay steps through `undo_step`/`redo_step`
  and `replay` (`:3406-3441`, `:3496-3524`), which change the buffer's text directly and
  never call it; both commands are in `EDITS_ONLY` (`core/src/principal.rs:73-74`). A
  guarded package's `run-command` of `undo` naming magit's rebase list
  (`packages/magit/src/rebase.rs:278`) or wgrep's export (`packages/wgrep/src/lib.rs:261`)
  changes it. Found by reading.

### Seventh pass (2026-11-24)

- **D22. Any principal reads the owner's last keyboard macro (kmacro R124, D3).**
  Resolved (round 7, 2026-11-24) with kmacro D3: the `setting` query refuses it to any
  principal but the owner (`core/tests/kmacro.rs::only_the_owner_reads_last_kbd_macro`).
  As found:
  `last-kbd-macro` (`core/src/kmacro.rs:1693`) is served to whoever asks
  (`core/src/lisp_settings.rs:459`): a guarded package reads the owner's recent keystrokes
  (never a secret prompt's, kmacro's secret rules). The rule and divergence are kmacro's;
  listed here as a principal reading the owner's state. Found by reading.

### Eighth pass (2026-11-24)

D22 was checked against the code and stays resolved: `setting_query` refuses
`last-kbd-macro` to an acting principal (`core/src/lisp_settings.rs:460-472`), and the cited
test asks as a guarded package and as remote control. Its reach is only as good as the
principal the query is answered for, which is D23.

- **D23. A guarded package's buffer reads are answered as the owner's (R54, R53, R9;
  high).** Resolved (round 8, 2026-11-24): the host answers a sandbox's `query` that
  names no live invoke for `floor` (`(unknown)`), as every other request, and the buffer
  backend names the running invoke in every query it sends
  (`lisp-host/src/host.rs::sandbox_tests::a_sandbox_query_with_no_live_invoke_is_not_the_owners`,
  `lisp/runtime/tests/protocol3-test.rkt`'s "the buffer backend's queries name the invoke
  that reads"). As found: The host answers a `query` for the principal of the live invoke it names, and for
  nobody (the owner) otherwise (`lisp-host/src/host.rs:2016-2028`), without the sandbox's
  floor that every other request gets (`request_principal`, `floor`, :430-438, :1790-1806).
  The buffer backend a command's code reads through sends its queries without an invoke
  (`make-protocol-backend`'s `query`, `lisp/runtime/client.rkt:923-924`; only
  `client-query`, :358-363, names one). So `buffer-substring`, `char-after` and the text a
  guarded package's command reads in a page buffer are answered with no acting principal,
  and `web_refuse_reading` lets everything through then (`core/src/web/reading.rs:73-75`):
  a guarded package reads any page of the default profile with no `page` grant and no
  question, against browser-security R29. A query sent after its invoke ended (a thread the
  package started inherits the invoke id; `live` has dropped it) or at load time is answered
  as the owner too, `last-kbd-macro` included. The tests of R29 and kmacro R124 set the
  principal in the core (`with_principal`) and never pass through the host or the Racket
  backend. Found by reading.
- **D24. Another principal's edits join the owner's held undo step (R55; low).**
  Resolved (round 8, 2026-11-24): `command_group` hands the held group only to a native
  command run for the owner; one run for a principal or for remote control gets a step
  of its own. As found:
  `command_group` gives every native command the held group when one is held
  (`core/src/editor.rs:2147-2151`), whoever it runs for; remote control's commands go
  through `run_with` with no forced group (`lisp-host/src/session.rs:1134`). A scheduled
  playback holds its group from its first key to its end, between slices too
  (`core/src/kmacro.rs:1354-1357`, :1727-1730), and the session serves remote control between
  slices (`Session::pump`, `lisp-host/src/session.rs:1023`); evil's insert visit holds one
  for as long as the owner stays in insert state. So a client's `delete-backward-char` made
  while a sliced `:%normal` runs, or while the owner is in insert state, is undone by the
  owner's next `u` with his own edits. Nothing is lost (redo gives it back). Found by
  reading.
- **D25. Rolling back site data or history needs only `external` (R56; medium).**
  Resolved (round 8, 2026-11-24): both commands are among `owner_only_command`'s
  (`OWNER_ONLY_RESTORE`, `core/src/principal.rs`). As found:
  `web-restore-site-data` is `external` and takes its copy and `yes` as arguments with no
  question (`core/src/web_profile.rs:693-751`); `history-restore-backup`
  (`core/src/history/mod.rs:1190`) is `local`. Neither is among `owner_only_command`'s
  names (`core/src/principal.rs:260-274`), so a guarded package granted `external`, or
  remote control, puts an older copy of the owner's site data back at the next quit (older
  logins and settings; the copy replaced is kept as a backup), and anyone runs the
  history's. Reported by the browser's part of this pass (browser-security D38 for the
  history command); the rule is this file's.


### Ninth pass (2026-11-24)

The three round-8 resolutions were checked against the code. D24 holds:
`command_group` gives the held group only when neither a principal acts nor remote control
is served (`core/src/editor.rs:2147-2156`). D25 holds: `OWNER_ONLY_RESTORE`
(`core/src/principal.rs:269-279`) is checked first in `principal_may_run` (:563) and by
remote control's own path (`core/src/remote_control.rs:2025`). D23 holds for the sandbox
only: the host's `query` arm now falls back to `floor()` (`lisp-host/src/host.rs:2026-2029`),
which is `(unknown)` in the sandbox and the owner in the owner's runtime, so the owner's
runtime keeps the hole for the guarded packages it holds (D26). The tests of D24 and D25 set
the principal inside the core (`set_remote_control_serving`, `run_command_for_invoke_by`):
neither passes through the host or the remote-control socket (D28).

- **D26. In the owner's runtime, a guarded package's hook functions and threads act as the
  owner (R57, R11, R9, R40, R54; high).** A package `use-package` loads from a directory of
  the owner's (`#:load-path`) is guarded and runs in the owner's runtime under the in-process
  guard ([broker](broker.md#R62)). A hook's run carries no principal (`Live::hook_run`,
  `lisp-host/src/host.rs:94-110`, `principal: None`) on R11's premise that "each
  function's requests carry its package", but three request kinds carry none: `ops`
  (`lisp/runtime/wire.rkt:433`; `protocol/src/message.rs` `LispToCore::Ops`), `query`
  (`protocol/src/message.rs:850-858`) and `read-from-minibuffer`, whose package the runtime
  sends only outside an invoke (`lisp/runtime/client.rkt:457`). The host then takes the
  run's principal, `None`, and falls back to `floor()`, which in the owner's runtime is the
  owner: batches (`host.rs:1911-1915`), queries (`:2026-2029`) and prompts (`:2281-2284`,
  `request_principal` with no claim). The same holds for a query naming an invoke that has
  ended (a thread the package started), which is answered rather than refused as R40
  requires (`:2016-2031`; only `ops` checks `live`, :1894), and for a batch with no invoke
  (load time, a thread: `:1911-1915`, applied with no class). So a guarded `#:load-path`
  package that adds a function to `post-command-hook` or `after-change-functions` reads any
  page of the default profile with no `page` grant (browser-security R29, through
  `web_refuse_reading`'s owner case), edits nodes outside its own buffers held to
  `external` (tree R65, the hook run's class), types into the owner's open prompt
  (`refuse_owner_prompt_edit` refuses only owner-only prompts when no principal acts,
  `core/src/minibuffer.rs:75-84`), opens prompts as the owner, and reads `last-kbd-macro`
  (kmacro R124). In the sandbox the same requests are `(unknown)`'s, which is safe but
  refuses a guarded package its own granted reads in a hook. The tests of R11 and R54
  (`core/tests/principals.rs`'s hook family, the host's sandbox test) never run a hook of a
  guarded package in the owner's runtime. Found by reading.
- **D27. A guarded package reads any file through its own `find-file` prompt's preview
  (R58, R19, R32; high).** `principal_may_use_file` allows a file command with no path,
  since "it prompts, and the prompt is the principal's" (`core/src/principal.rs:667-671`).
  `find-file`'s prompt previews the selected file (`core/src/files.rs:1713-1721`), and the
  preview visits it with the editor's own file access and no principal check
  (`core/src/pickers/mod.rs:855-883`, `visit_file` at :878) after every command and every
  batch (`minibuffer_refresh`, `core/src/minibuffer.rs:1145-1147`; `core/src/batch.rs:374`).
  The opener may type into its own prompt (`refuse_owner_prompt_edit` lets the opener's
  batches through, `core/src/minibuffer.rs:75-84`) and move its selection (`ACTS_ON_PROMPT`).
  So a guarded package runs `find-file` with no argument, writes `~/.ssh/id_ed25519` into the
  prompt, and the preview opens the file in a buffer, which the package then reads with
  `buffers` and `buffer-substring` (R44: the buffers' text is readable). The accepted
  action would have been checked (`PromptAction::Command` runs `find-file` again with the
  path); the preview is not. Any file the owner can read, up to 1 MiB
  (`PREVIEW_MAX_FILE_SIZE`), reaches the package with no grant and no question, the
  sandbox's operating-system confinement included, since the editor reads it. Found by
  reading.
- **D28. Tests that do not cross the boundary (R8, R9, R11, R12, R13, R19, R21 to R24,
  R26 to R29, R32, R34, R36 to R39, R44, R49, R51, R55, R56; medium).** These rules are
  about what a guarded package or remote control can do, but their tests set the principal
  inside the core: `core/tests/principals.rs`'s `run` calls `run_command_for_invoke_by`
  with the principal given, or `set_remote_control_serving`, and `core/tests/grants.rs`
  builds `Principal::Lisp` by hand. None sends a request through the Lisp host (where
  `request_principal`, `floor` and `known_package` decide the principal, and where D23 and
  D26 lived), nor through the remote-control socket. R39's test checks the core's default,
  not that `StartingHost::finish` sets the owner packages before the handshake
  (`lisp-host/src/host.rs:139-142`). Only R5, R40, R48, R53 and R54 have a test through
  the host, and R14, R15, R17, R20 and R33 one through a real runtime or socket. Found by
  reading the Conformance table against the tests.
- **D26** Resolved (SEC-0166): every request names its package and the host's
  `principal_of` takes a request as the owner's only when it provably is (the section "The
  inversion" above). Tested by R57's tests, through the host and the real runtime.
- **D27** Resolved: `preview_buffer` reads a file not yet open only under the opener's own
  file grant (`prompt_opener_may_read`, R58). Listing a directory's names in the prompt's
  completion is not reading a file and stays; recorded here as what R58 does not cover.
- **D28** Resolved in part: a reusable harness (`GuardedHost`, `tests/integration/src/boundary.rs`)
  and a test through the boundary for the rules in the table under Conformance; the rest are
  listed there as still to do.
- **D29** Resolved (R59, the owner's decision): the owner's settings are not sent to the
  sandbox and no other principal reads them.
- **D30** Resolved (step 3): the code stands and R28 is read with minibuffer R90, which
  settled it (a secret's length and the timing of its keys are the owner's): `point` and
  `point-max` of a concealed buffer are refused to every caller, through `decide`'s
  `Query` kind (R78). As first found: the core refused them where R28 said they were
  still answered (`lisp-host/src/boundary_tests.rs`, ninth pass).
- **D31 (R48, R57; low).** An owner's command a guarded package runs (R10) that adds a hook
  or starts a thread leaves it as the owner's: the runtime records `current-package`, the
  owner's, and no request carries the invoke's principal to the hook's later runs. Its code
  is the owner's own; what it does with the package's arguments later is not held to the
  package. Not fixed in the ninth pass.
- **D29. Every Lisp-defined setting's value reaches the sandbox (rules unsure; medium).**
  A setting whose definer is Lisp is queued for every runtime when it changes
  (`core/src/settings.rs:372-381`; `Mail::take_setting_changes`,
  `lisp-host/src/route.rs:492-505`) and sent before every invoke (`host.rs:1024-1032`);
  the `setting` query answers any principal for any setting but `last-kbd-macro`
  (`core/src/lisp_settings.rs:459-485`). So a value the owner's init file or an Elisp
  library it loads keeps in a `defcustom` (an API key, a token, a host name) is sent to the
  sandbox and read by any guarded package there. No rule says whether a principal may read
  another package's settings; R44 lists "the buffers' text", not settings. Either a rule
  that a principal reads only its own package's settings and the core's, or one that says
  settings are not secret and points secrets to the secret store, is needed. Found by
  reading.

### Tenth pass (2026-11-24)

Round 9's resolutions checked against the code. D26 holds for the request kinds that go
through `principal_of` (`lisp-host/src/host.rs:536-554`): `ops` (:1955), `query` (:2080),
`read-from-minibuffer` (:2332-2335), `run-command` (:1736), bindings and advice
(`binding_principal`, :503-515), `process-send`/`-close`/`-kill` and `file`
(`process_request_principal`, :2812-2821); its tests cross the host and the real runtime
(`tests/integration/tests/boundary.rs`). It does not hold for `process-start`,
`create-buffer` and `subscribe`, which never reach `principal_of` (D32, D36). D27 holds for
the check (`prompt_opener_may_read`, `core/src/principal.rs:560-567`, called at
`core/src/pickers/mod.rs:877`), but the read after it is not the file checked (D38). D29's
read check holds (`core/src/lisp_settings.rs:459-485`), but a guarded Elisp package can make
itself the definer of the owner's setting and so pass it (D40), and the socket's `query`
reads settings with no principal ([remote-control](../platform/remote-control.md) D37).
D30 is still open. D31 is still open and broader than it says (R66, D39, and
[commands](../input/commands.md) D-C3 for process callbacks). R50's "no Lisp request feeds
keys" is out of date: `execute-kbd-macro` exists and is the owner's only
([kmacro](../input/kmacro.md) R70), so such a request is refused rather than carrying its
principal into R49.2; R50 stands with that reading.

- **D32. A program is started for the command's package, not for the request's principal
  (R60, R12, R15, R57; high).** `process_start` (`lisp-host/src/host.rs:2743-2808`) never
  calls `principal_of`: inside an invoke it takes the package that defined the invoke's
  command (:2785-2792), whatever the invoke's `principal` and whatever package the request
  names; only a hook's run (:2769) and remote control's `eval` (:2785) take another. The
  core's on-behalf principal, which would add the acting principal's grant to the check
  (`core/src/process.rs:609-624`), is set only while a native command runs for a principal
  (`core/src/principal.rs:416-421`) or while remote control is served
  (`core/src/remote_control.rs:2690`), never while the host serves a Lisp invoke's
  requests. So: (a) a guarded package (in the sandbox too, by a forward) that runs an
  owner's `external` Lisp command through `run-command` has the programs that command
  starts started as the owner, with no grant of its own and no question, and with
  arguments the package chose; (b) in the owner's runtime, a guarded package's function
  (an `elisp-package` library's, a `#:load-path` package's) that the owner's command calls
  and that starts a program starts it as the owner, though the inversion makes every other
  request of that function the package's; (c) a command remote control ran that is still
  running after the serving window starts its programs as the owner (R38, D12). The
  boundary test of R10 reads `last-kbd-macro` in the owner's command and never starts a
  program. Found by reading.
- **D33. Every owner's Lisp command is open to every guarded principal, with the owner's
  Racket rights (R61, R10, R17; medium, depends on the owner's commands).** `run_with`
  hands a Lisp command to the host (`core/src/editor.rs:1693`) before `may_run_native_now`
  checks the principal (:1708), so R17 is never made for a Lisp command: an owner's Lisp
  command runs for any guarded package whose command's class permits it (R22 only). The
  runtime runs its body as the owner's package (`lisp/runtime/client.rkt:1430`,
  `call-as-package` of the command's package, which for the owner only sets
  `current-package`), with no guard: what it does in Racket (files, network,
  `subprocess`, `eval` in the init files' namespace) is the owner's, whatever the package
  passed as arguments or put in the buffer it named. Programs started through the core are
  D32. `control-eval`, `control-eval-register` and `remote-control-eval`, the evaluators
  edom's own Lisp defines, refuse a Lisp caller themselves (`for-a-lisp-command?`,
  `lisp/init/eval.rkt:243-246`, `:308-311`, `lisp/init/remote-control.rkt:178-183`), and
  the core marks them as evaluating (`core/src/eval.rs:357`,
  `core/src/evil/expression.rs:494`, `core/src/remote_control.rs:3101`) but never checks
  the mark for a Lisp command; an owner's own command that evaluates or runs what it is
  given has neither. Found by reading.
- **D34. A guarded package's code inside another's chain acts as itself, with its own
  grants (R62, R10; medium).** `principal_of` returns the named package before it looks at
  the invoke (`lisp-host/src/host.rs:542-548`). So when package *P* runs package *Q*'s Lisp
  command through `run-command`, the invoke runs for *P* (R10) but every request *Q*'s code
  makes names *Q* and is made for *Q*: *P* uses *Q*'s `file`, `page` and command grants with
  its own arguments, and with D32 *Q*'s process grants (`process_start` takes *Q*'s package
  as the command's). The other way, *Q*'s library code that *P*'s command calls acts with
  *Q*'s grants only, which is right for *P*'s and wrong for *Q*'s. R10's boundary test
  (`lisp-host/src/boundary_tests.rs:43-73`) runs only an owner's command in *P*'s chain.
  Found by reading.
- **D35. `(unknown)` is asked about, granted, and owns commands (R63; medium).** R19's
  question names whatever principal acts (`core/src/principal.rs:694-711`), and
  `ask_for_grant` (`core/src/grants.rs:788-850`) excludes no name; `Grants::declares`
  (:378-385) is true for a package no use-package declared, so the owner is asked "Lisp
  package (unknown) ..." for files, and the sandbox's `file` request asks the same through
  the file worker (`refuse_ungranted`, `lisp-host/src/host.rs:3117-3150`); only
  `access-refused` leaves it out (:2626). One `always` makes every request no one can be
  shown to have made, in both runtimes, share that grant. `define-command` and
  `define-mode` with no package define `(unknown)`'s commands (`known_package`,
  :2105-2108, :2246-2262; `Editor::lisp_may_define_command` allows a new name for any
  principal), which every `(unknown)` request may then run (R17.5). The inversion's text
  says `(unknown)` "has no rights"; it has a guarded package's ungranted share and whatever
  is granted to it. Found by reading.
- **D36. `create-buffer` and `subscribe` bypass the decision point (R64; low to medium).**
  `create-buffer` carries no package and is decided for no principal
  (`lisp-host/src/host.rs:2546-2580`); with `show` it switches the selected window to the new
  buffer (`core/src/lisp_queries.rs:84-88`) from any request, a guarded package's hook
  function, timer or thread included, at any moment but while a prompt is open. The owner,
  typing, puts his next keys into the package's buffer, which the package reads with
  `buffer-substring`. `subscribe`'s package is taken as the runtime claims it
  (`lisp-host/src/host.rs:2007-2013`), not through `known_package` (R5), and it is what
  R29's timer check reads (`core/src/timers.rs:168-184`); see
  [settings-hooks-modes](../input/settings-hooks-modes.md) R89. Found by reading.
- **D37. A request naming an ended invoke is decided by its package for bindings, advice,
  process requests and files (R65; low).** `binding_principal`
  (`lisp-host/src/host.rs:503-515`) and `process_request_principal` (:2812-2821) fall back to
  the named package when the invoke is not live; `principal_of` gives the owner for an
  owner package named outside a live invoke (:551). So a thread the owner's command left
  while it ran for a guarded package (D31) binds keys, adds advice and writes to processes
  as the owner once that command has ended. Found by reading.
- **D38. A preview checks one path and reads another (R67, R58, R32; medium).**
  `preview_buffer` checks `prompt_opener_may_read(path)`, which resolves the path's links
  (`core/src/principal.rs:560-567`), then takes `metadata(path)` and `visit_file(path)`
  (`core/src/pickers/mod.rs:877-884`), each following links again. The opener refreshes
  the preview whenever it likes (every batch to its own prompt, `core/src/batch.rs:374`),
  so a package with a `file` grant on a directory it can write swaps a link there between
  check and visit and tries again until a visit reads the file the link names, as D6 says
  for file commands. Found by reading.
- **D39. The owner's registered code runs as the owner when guarded code reaches it from a
  hook run or a thread (R66; low).** The runtime runs what the owner's code registered as
  the registrar's package: hook functions (`lisp/runtime/client.rkt:1208`), function
  advice (`lisp/runtime/api.rkt:1090`), process callbacks (`lisp/runtime/client.rkt:1309`),
  mode bodies (`lisp/runtime/api.rkt:1381`), `#:config` thunks
  (`lisp/runtime/package.rkt:1048-1056`). Their requests name an owner package, and in a
  run whose requests are each function's (a hook's run, remote control's `eval`) or with no
  live invoke `principal_of` makes them the owner's (`lisp-host/src/host.rs:550-552`). So
  guarded code that, in its hook function, calls a function the owner advised, or that a
  hook of the owner's then acts on, has the owner's code act on its arguments as the owner
  (inside a guarded command's live invoke the invoke's principal wins); and an owner's
  command a guarded package ran leaves process callbacks that run as the owner, though the
  host knows whose the process is (`process_principals`, :2806). A procedure of a guarded
  control-Lisp package that reaches the owner's code raw (`hook-functions`' answer,
  `lisp/runtime/api.rkt:904-911`; a value a guarded call returns, which only Elisp's
  `claim-lambdas!` wraps, `lisp/elisp-lite/data.rkt:536`) runs as the owner with no guard
  if the owner's code calls it ([broker](broker.md#R78)). Found by reading.
- **D40. A guarded Elisp package takes over the owner's settings and the core's (R68, R59;
  high).** `define_lisp_setting` (`core/src/lisp_settings.rs:250-262`) checks a package's
  name only for a control-Lisp package (`PACKAGE-NAME`); an Elisp package's `defcustom` of
  any name skips the checks the other branch makes (:263-276: "a setting of edom", "defined
  already, by"), and `split_setting_name` gives no package prefix for a name already
  defined (`core/src/package/mod.rs:1370`). `insert_lisp_setting` (:304-320) then makes the
  package the definer, keeps any value already set, and drops the setting's `apply`. So a
  guarded Elisp library that `defcustom`s one of the owner's control-Lisp settings becomes
  its definer: `setting_is_principals` (:483) is then true for it, the sandbox is sent its
  value (`lisp-host/src/route.rs:497-514`), and it may set it, so the owner's code reads a
  value the package chose (R59 defeated). One that `defcustom`s a core setting the owner
  has not set (`search-engine`, `core/src/browse.rs:206`) puts its own default in force: a
  library sends every search typed in the address bar, a pasted secret included, to a
  server of its choosing. Native packages' settings are refused first (:230-238). Found by
  reading; not reproduced (the runtime's own refusal of the owner's Elisp variables,
  SEC-0092, does not reach a control-Lisp or core setting).
- **D41. A mode body run outside a command runs as the mode's definer after remote
  control's serving (R49.4; low).** A major mode's body for a file remote control's `open`
  visited runs from `Session::pump` after serving has ended
  (`lisp-host/src/session.rs:929-936`, `:1026-1027`), for the mode's package, not for
  `remote-control`; inside a command the body keeps the command's principal. Reported by
  the input part of this pass.

### Round 10 (2026-11-25): the tenth pass resolved

- **D31** Resolved (SEC-0167): work the owner's code leaves while it runs for another
  principal keeps that chain (R66): the runtime's `current-chain` is kept by hook
  functions, timers, process callbacks, setting watchers and advice and inherited by
  threads, and each request made in it is preceded by a `chain` notification (protocol
  22). Tested by R66's test.
- **D32** Resolved (SEC-0167): `process_start` decides the principal with `chain_of`
  (`principal_of` and the invoke's chain), starts the program for it under
  `Editor::with_chain`, and every other principal of the chain must hold the program
  too (`ProcessAccess::set_chain`). Tested by R60's tests.
- **D33** Resolved: `run_with` checks every Lisp command that starts while a principal
  other than the owner acts (`principal_may_run_lisp`, before the invoke is sent): an
  evaluator never, an owner's command only with a `command` grant
  (`use-package`'s `#:grants ((command "NAME"))`, or the owner's answer to the question
  the refusal asks); remote control's own `eval` stays its plumbing. Tested by R61's tests.
- **D34** Resolved (SEC-0167): a request is held to every principal of its chain
  (`Live::chain`, `Editor::acting_links`): native commands (R17, R19), page reads (R29)
  and programs are checked for each. Racket's own guard of a package's code in the owner's
  runtime still checks that package's file and network grants alone (the guard does not
  know the chain): Q's library code that P's command calls reads Q's granted files with
  P's arguments in Racket; the core's checks hold. Tested by R62's test.
- **D35** Resolved: `Grants::declares` is false for `(unknown)`, `grant` keeps nothing for
  it, `ask_for_grant` never asks about it, and the host refuses `define-command`,
  `define-mode` and `define-derived-mode` of `(unknown)` (but the runtime's own
  `run-mode-body`). Tested by R63's test.
- **D36** Resolved: `create-buffer` names its package (protocol 22) and shows a buffer only
  for the owner's code or a principal's own command; `subscribe`'s package goes through
  `known_package`, and the owner's code adding a function in another's chain adds it for
  that principal. Tested by R64's test.
- **D37** Resolved: `binding_principal` and `process_request_principal` refuse a request
  naming an invoke that has ended (`not-running`). Tested by R65's test.
- **D38** Resolved: an other principal's preview visits the resolved path its grant was
  checked on, read with `read_no_follow` (`O_NOFOLLOW`, then read from that descriptor).
  R32's file commands (D6) still check and then open. Tested by R67's test.
- **D39** Resolved: the owner's registered code keeps the chain it was registered in
  (D31); a guarded package's hook function reaches the owner's code only wrapped to run as
  the package ([broker](broker.md) D39). Tested by R66's test and broker R78's.
- **D40** Resolved: `define_lisp_setting` refuses, for any file's package, a name that is
  a setting of edom or that another file defined and holds. Tested by R68's test.
- **D41** Resolved: a mode body due outside a command carries the principal that acted
  when the buffer was given its mode, and the session runs it for that principal. Tested
  inside the core (R49 (4)).

### Step 1 (2026-11-25, SEC-0168): one principal per connection

- **D15** Resolved: the owner's runtime holds no guarded code (R70) and refuses a request
  naming a guarded package (R69), so an escape of the guard has no owner's name to claim
  there; in the sandbox an escape reaches the sandbox's packages only (broker D27, step 2).
- **D26** Moot in the owner's runtime: nothing guarded runs there to have hook functions
  or threads. In the sandbox R53 and R57 hold as before.
- **D31** Moot in the owner's runtime for guarded code: a guarded package reaches the
  owner's code only by running his command (R61, a `command` grant), whose later work keeps
  the chain it was made in (R66), sent by the owner's own code, which may hold itself to
  less and nothing more (R69).
- **D34** The guard's half resolved: no guarded package's Racket code runs in the owner's
  runtime, so no Racket guard there decides for one; in the sandbox the core's checks hold
  as before, and a package with powers gets a runtime of its own in step 2.
- **D39** Moot in the owner's runtime: no guarded hook function or procedure is there to
  reach the owner's registered code ([broker](broker.md) D39, R78).
- **D42 (R72, R60; low, safe).** A program grant is held by a file of the owner's (the
  init file whose code asks, or the package of the command that runs), not by the owner as
  a whole: code of his runtime that names no file (edom's own runtime code) outside any
  command has no grant and is refused a program, inside a command it has the command's.
  Stricter than "the owner may", and path-dependent for that one sender; the matrix suite
  leaves the cell out. Step 3's typed principal decides whether the owner's code holds
  programs as a whole.
- **D43 (R71; low).** Remote control's `eval` with the `network` or `files` capability
  reaches neither in its sandboxed runtime: Seatbelt refuses the network, and the brokered
  `file` request is elisp-lite's, while `eval` is control Lisp. Before step 1 the blanket
  grants opened them under the in-process guard. Brokered network is step 2.

### Step 2 (2026-11-26, SEC-0170): a runtime per package with powers

- **D27 of [broker](broker.md)** Resolved for packages with powers (R73): a package that
  holds one is alone on its connection, so no other package can sign as it, reach its
  memory or call its functions; the packages that share the sandbox hold no power there, so
  an escape of the guard among them reaches edits and queries only. Seen failing with the
  placement before this step: three cells of the connection matrix (the shared sandbox
  naming a sibling that holds a program grant, from a hook's run; a package granted a
  program while it shares, from its invoke and from a hook's run) were allowed.
- **D43** The network half resolved: `eval` reaches the network through the brokered
  `fetch-url` ([broker](broker.md#R79)) under `remote-control-grants`' `network` (the
  blanket grant), as a package does under its `net` grants. Files remain: the brokered
  `file` request is elisp-lite's, and `eval` is control Lisp, whose file functions do not
  yet ask the core when the OS refuses them.
- **D44 (R73, [broker](broker.md#R66); medium, found by the end-to-end test).** A guarded
  Elisp package's `file` grant is refused inside a sandboxed runtime by the in-process
  guard (`package pa may not use DIR (the owner was asked)`) before the OS refuses the open,
  so the core's brokered `file` request is never made: the grant does not reach the
  package, alone or shared, before this step as after
  (`tests/integration/tests/boundary.rs::a_package_cannot_use_a_siblings_grant_through_its_functions`
  asserts it as it is). Likely the guard's directory, resolved with `real` inside the
  sandbox (its stored-spelling read of a directory the profile refuses), differs from the
  path it checks. Untested beyond that assertion.
- **D45 (R73.2; low).** A package granted a power while it shares the sandbox cannot use
  it until its next load: a `once` grant answered then is spent on nothing, and the package
  meanwhile is refused what it was just granted. Moving it at once would restart the shared
  runtime under the other packages.
- **D46 (R73.3; low).** A library of a package with powers loads twice (in that runtime and
  where it is itself): its commands, keys and settings are defined from both, and the last
  definer's runtime is where its commands run. Its requests in either are held to the
  library's rights by the chain (the command's principal), so nothing is gained, but
  `describe-key` may name either runtime's definition.

### Step 3 (2026-11-26, SEC-0171): a typed principal in the core

- **D12, D30** Resolved: see above.
- **R49's remaining paths** Resolved: helia's rerun after trust (its `AfterTrust` keeps
  the principal, read again, and reruns with `Ed::run_command_as`), a preview's visit (as
  the prompt's opener, `decide`'s `PreviewFile`), the keymap wait's replay (each key with
  the waiting principal, read again), lazy calls and mode bodies (read again), a macro's
  playback (the player's, read again; the keys typed meanwhile their typist's).
- **D42 (R72, R60; low, safe)** still open: a program grant is still held by a file of the
  owner's, not by the owner as a whole. The typed principal makes the owner one value
  (`Principal::Owner`), but the process choke point is told the file (`Principal::lisp`)
  and the broker's `on_behalf` name, not the request's `Principal`; making the owner's
  code hold programs as a whole is a choice about the choke point that step 4's handles
  will make (`Ed::broker()` narrowed, programs by handle).
- **D47 (R76; low).** The Lisp host keeps its own name-level principal (`Option<String>`,
  `None` for the owner's runtime) for its connection rules (R69 to R73) and converts it
  to a `Principal` at each call into the core (`LispHost::core_principal`, with the proof
  the invoke was started with, `Live::started_by`). A hook's run, a process callback and a
  thread the runtime starts carry no front-end proof: their owner's requests are his
  runtime's. The conversion is one function, but the host's own fields (`Live::principal`,
  `process_principals`) are not yet the typed value.
- **D48 (R75; low).** `handle_key`, `run_command` and `menu_command` make the owner's proof
  only when no request is served (the core's principal is `Principal::EDOM`); called
  inside a request they are that request's, read again. The front end calls them between
  requests only, so this holds for the app; it is a rule of use, not of the types.
- **D49 (R76; low).** `open`'s visit (remote control) and the edit server's run as edom's
  own (`Core`), held; the mode body a visit makes due outside a command then runs as
  edom's, not remote control's: the hold (R98) is what keeps a project's code from
  starting, as before step 3.

### Step 4 (2026-11-26, SEC-0172): handles for high-value objects

- **D6** Resolved for brokered file requests: the file worker checks the resolved path and
  makes the request below the handle of the directory the grant names, each name opened
  with `O_NOFOLLOW` ([broker](broker.md#R80)), so a link swapped in after the check is not
  followed (seen failing before: `lisp-host/src/host.rs::sandbox_tests::a_link_swapped_under_a_handle_is_not_followed`
  read the file outside). Still open for R32's native file commands a guarded principal
  runs (`find-file` of a granted file): `principal_may_use_file` checks the resolved path
  and the visit opens it by name, which a link swapped between the two redirects (low:
  the swapper needs a program or file grant on that directory).
- **D42** Resolved (R83): the owner's code holds every program as a whole.
- **D43** The files half resolved: control Lisp's `insert-file-contents` and
  `directory-files` ask the core's broker when the OS or the runtime's guard refuses them
  ([broker](broker.md#R82)), so remote control's `eval` reads files under its `files`
  capability.
- **D44** Resolved ([broker](broker.md#R82)): the in-process guard's refusal inside a
  brokered access is handed to the core, which decides and asks; seen failing before
  (`tests/integration/tests/boundary.rs::a_package_cannot_use_a_siblings_grant_through_its_functions`
  waited for a write that never came).
- **D50 (grants-trust R58; low).** A file the owner picks for a package that shares the
  sandbox is reachable by a sibling that escapes the in-process guard and signs as that
  package (the shared sandbox holds no other power, P11). Moving the package to a runtime
  of its own for one pick would restart the shared runtime under the others (as D45).
- **D51 (grants-trust R58; low).** A pick lasts the session, not the invoke the review
  proposed: an Elisp package's file prompt is usually read inside its command, but its
  callbacks and timers read the file after the command has ended. `revoke-grant` takes a
  pick back at once.
- **D52 (R86; low).** The network's handles are still the host names of `net` grants
  checked at each fetch and redirect (broker R79), not connections the broker opened; a
  name resolved to another address since the grant reaches that address. The page's,
  program's, command's, setting's and file's are as R86 says.
- **D53 (packages api R49; low).** A native package still names its own principal
  (`Principal::Core(NAME)`) to the process facade: native code is trusted (the threat
  model), and the facade lends no grants, so it cannot widen what Lisp packages hold, but
  one native package could start another's programs by naming it.

### Eleventh pass (2026-11-26): the permission model attacked

Each invariant P1 to P12 was attacked against the code at `904852a4`. The new model holds
where it was made a type or a connection: no non-owner connection is the owner's (R69), the
eval runtime is remote control's, `decide` has no wildcard arm, the front end's proof has
one private maker, and neither remote control's `keys`, the owner's runtime alone, a macro,
`.` nor a keymap replay answers an owner-only question. It does not hold where placement
and the old name strings meet.

- **D46** Reopened as **D54** (the direction D46 did not consider).
- **D54 (R87, P11, P1; serious; reopens [broker](broker.md) D27).** A package with powers
  is loaded again in the shared sandbox when a powerless package needs it, and its powers
  work there. `homes` (`lisp-host/src/session.rs:195-240`) gives a powerless dependent S
  the home `Shared` (`:204-207`), so P's homes are `[Alone(P), Shared]`;
  `route_package_loads` loads P's copy in the shared runtime (`:747-781`) and calls
  `set_shared` only for the first home (`:753-757`), so P's shared flag stays false. The
  copy's name is added to the shared host's `packages` (`lisp-host/src/host.rs:1466-1469`),
  so `known_package_of` (`:4132-4137`) and `principal_of` (`:874-879`) accept P's name
  there as P; `refused_by_connection` refuses nothing for `Role::Sandbox` (`:647`); grants
  look at the name's shared flag only (`core/src/grants.rs:698`, `:724`). So any package
  whose author lists a powered package (magit with `process git`) in its own
  `Package-Requires` gets that package's functions into its own runtime: it adds one to a
  hook, a hook's run makes each function's requests as its package (`by_function`), and
  git runs as magit with S's arguments, with no escape of the guard. P's commands are
  defined from both runtimes and the last definer's runs (`host.rs:2771`), so P's own
  commands may run in the shared runtime too. When P has no runtime (the cap), P's shared
  copy still runs, powers live. These are the cells step 2 closed (D27's resolution).
- **D55 (R88, P4, P6; moderate).** Deferred work keeps a `Principal`, not its chain: a
  prompt's opener (`core/src/minibuffer.rs:876-879`) and its action, run with
  `with_principal(opener)`, which keeps the accepter's `acting_chain`
  (`core/src/editor.rs:2097-2103`); a preview decided with `chain: Vec::new()`
  (`core/src/principal/mod.rs:632-636`, `core/src/pickers/mod.rs:880-893`); `LazyCall`
  (`core/src/package/use_package.rs:316-329`), `KeymapWait` (`core/src/editor.rs:159-167`)
  and mode bodies (`core/src/major_mode.rs:718-727`). A package Q with no grants that runs
  P's command (`core/src/principal/mod.rs:727-730`) has what that command defers (its
  prompt's action and pick, a lazy call, a mode body) run as P alone, with P's grants. Q
  steers P only through arguments and data.
- **D56 (R89; minor).** `AnswerOwnerQuestion` ignores the proof's `read_at`
  (`core/src/principal/decide.rs:190-204`); the typed-ahead check compares the time the key
  is handled with `seen_at` (`core/src/editor.rs:3445-3451`), and the proof's time is
  `Instant::now()` at handling (`core/src/principal/who.rs:57-64`), not the front end's
  `received` (`engine/src/engine.rs:384-386`). Keys held in a macro's typeahead keep a
  fresh front-end proof (`core/src/kmacro.rs:789-793`), so they, and keys queued behind a
  stall, answer a question handled 500 ms after it appeared though typed before. The proof
  uses the real clock, the delay the editor's injected one. `ReleaseHold` already decides
  by `read_at`.
- **D57 (R90, P7; minor).** Gates outside `decide`: the ambient `owner_key`
  (`core/src/editor.rs:2855-2858`, `lisp-host/src/session.rs:1119-1124`) stays on while a
  guarded package's command the owner's key ran is served, so that package's prompts skip
  the typed-ahead guard and its remote connects count as the owner's (ssh's questions for a
  host it names: `core/src/remote/ops.rs:78`, `core/src/remote/visit.rs:393`, `:904`,
  `core/src/remote/dir.rs:319`, `:547`, `:710`); the pick grants outside `decide`
  (`core/src/lisp_read.rs:356-392`); remote control's command grants are names
  (`core/src/remote_control.rs:2087-2089`, `:2370-2376`, `:2741`), and
  `principal_may_run_lisp` returns for remote control before R85's definition check
  (`core/src/principal/mod.rs:729`); `Principal::Page` is never made (matched only at
  `core/src/principal/decide.rs:335`): page events run as `Core("edom")`
  (`core/src/web.rs:1459` via `core/src/messages.rs:145`), their questions decided by
  origin in `core/src/web/ask.rs`.
- **D58 (R91, P3, P12; minor).** The front-end proof is `Copy` and outlives its event: it
  is copied into `RemoteInvocation::principal` (`core/src/editor.rs:1707`, `:1800`) and
  `Live::started_by` (`lisp-host/src/host.rs:816-826`), which `core_principal` gives every
  owner-runtime request naming that invoke (`:812-832`). A background invoke the owner's
  key began, a thread it spawned, an approved library's command he pressed, each passes
  R80's gate (`core/src/principal/decide.rs:162`) by `run-command` of an owner-only command
  for as long as the invoke lives. The pick still refuses (it was read before the prompt).
  `Ed::run_command_as` (`packages/api/src/ed/command.rs:37-46`) takes an unreplayed proof;
  helia replays (`packages/helia/src/lib.rs:978`), nothing enforces it.
- **D59 (R91; minor, needs local execution).** `edom-shell --script` feeds keys and
  commands through the front-end entries (`shell/src/runner.rs:194-197`, `:259`), so they
  carry front-end proofs, against grants-trust R47 and R48.
- **D60 (R75; minor).** The check that only the Lisp host makes the runtime's proof is a
  text search for `owner_runtime()` (`core/tests/owner_proof.rs:56`); `OwnerProof` reaches
  every native package through `pub use edom_core::principal` (`packages/api/src/lib.rs:52`)
  and an alias passes the search. That proof answers no owner question; native code is
  trusted.
- **D61 (R92, P9; minor).** Principals and package names share one string namespace:
  `Principal::named` reads `remote-control` as `RemoteControl` and `(unknown)` as `Unknown`
  (`core/src/principal/who.rs:134-140`); `store::valid_name` accepts `remote-control`
  (`core/src/package/store.rs:81-86`); only the native package of that name blocks it
  (`core/src/package/use_package.rs:1696`).
- **D62 (R93, P2; moderate).** An approved library's files are checked only while it loads:
  the digest check runs while `current-owner-library-files` is bound
  (`lisp/runtime/package.rkt:963-994`), only in `call-with-owner-library`
  (`lisp/control/main.rkt:1338-1350`). An `autoload` stub (`lisp/elisp-lite/data.rkt:672-687`),
  a `require` or `load` in a function body and a `with-eval-after-load` body that loads a
  file read later run unchecked as the owner; `elisp-package` libraries are not in
  `store-dirs`, the other check. A file of an approved directory library changed after
  approval (a `git pull`, a package with a write grant there) runs as the owner when its
  autoload fires. A relative `load` is tried against the runtime's current directory
  (`data.rkt:640-646`). `#:load-path` and store libraries are in `store-dirs` and hold.
  Minor beside it: `check-manifest!` hashes an owner file and the loader reads it again
  (`lisp/runtime/owner.rkt:66-77`, `:205-210`), a window only a writer of the owner's own
  directory has.
- **D63 (minor).** A refusal's text lacks a line continuation
  (`core/src/principal/mod.rs:754`): "runs with              his rights".
- **D49** Real risk restated: low, but it is "absence is the owner" under another name:
  `Core("edom")` holds the owner's rights but R80's for what no request began (auto-revert,
  the edit server's visits, page events, D57). It is safe only while that work takes its
  input as data.
- **D51** With [grants-trust](grants-trust.md) D25 (a pick of a file the owner did not
  see) and D55 (a pick made for P while it runs for Q), the session's lifetime makes a bad
  pick worth more: moderate together, low alone.
- **D52** Raised to moderate: see [broker](broker.md) D44 (DNS rebinding to loopback and
  private addresses).
- **D53** The text is narrower than the code: see [packages api](../packages/api.md) D11
  (the facade takes any `process::Principal`, `Owner` and `Lisp` included).
- **D47, D48, D50** Verified as written; real risk low (D48's one caller outside the front
  end is D59).

### Eleventh pass, fixes (2026-11-27)

- **D54** Resolved (SEC-0173): the copy of a package with powers that the shared sandbox
  loads for a package there that needs it is that dependent's code, not the package. The
  shared host keeps its name apart (`copied_in`), never among the names it accepts: a
  request naming it is made for its invoke's principal (`(unknown)` in a hook's run), so
  none of the package's powers is reached from the shared sandbox, and its
  `define-command`s are refused there, its commands staying its own runtime's. The copy is
  sent no grants. A dependent reaches the package's powers only by running its commands
  (`run-command`, forwarded to the package's own runtime). Tested by R87's test.
- **D52** Resolved with [broker](broker.md) D44 (SEC-0173): a package's network handle reaches
  only public addresses unless its grant names a local one.
- **D62** Resolved in part (SEC-0173): `call-with-owner-library` registers each approved
  file and its directory for good (`approved-library-files`, `approved-library-dirs`), and
  the Elisp source check holds every later read in such a directory (an autoload firing, a
  `require` or `load` in a function body) to the approved files and digests, as a store
  directory is held. Not built: a relative `load` is still tried against the runtime's
  current directory before `load-path` (dropping it broke how a store package's main file is
  found, and is left for a change of its own); and `check-manifest!`'s second read of an
  owner file.
- **D55** Resolved in part (SEC-0173): a prompt keeps the chain of the request that opened
  it (`MinibufferState::opened_chain`, handed on at acceptance as `accepted_chain`); its
  action runs `with_chain(opener, chain)` and its preview is decided and visited for the
  opener's whole request. Not built: `LazyCall`, `KeymapWait`'s replay, mode bodies and an
  embark export of a prompt's candidates still keep a principal without its chain.
- **D63** Resolved (SEC-0173): the three refusals whose source line was continued without
  a backslash (a guarded package running the owner's Lisp command, the owner's runtime
  naming a guarded package, remote control's eval leaving code behind) read as one
  sentence. Tested by `lisp-host/src/boundary_tests.rs::refusals_read_as_sentences` (seen
  failing first).
- **D61** Resolved (SEC-0173): `principal::is_reserved_name` (`remote-control`,
  `(unknown)`, `edom`, in any case) is refused by `store::valid_name`, so by `use-package`
  with a source or a load path, the lock file and the store's listing, and by
  `define-package`; the native packages of those names are declared before the check
  and are unaffected. Tested by R92's test.
- **D58** Resolved in part (SEC-0173): `Ed::run_command_as` replays the owner's proof
  whatever it is passed, so a native package's kept work never holds a key's proof. Not
  built: the core's own `Editor::run_command_as` keeps the proof it is given (the front
  end's menu and command entries run through it with a fresh one), and a background invoke,
  a thread the owner's runtime starts and an approved library's call path still hold the
  invoke's front-end proof (`Live::started_by`) for as long as the invoke lives.

### Fix round 11b (2026-11-27, SEC-0174)

- **D62** Resolved (SEC-0174): `load` of a relative name looks in `load-path`, then beside
  the file being loaded (`current-load-file`), and never in the runtime's current
  directory (`lisp/elisp-lite/data.rkt`, `load`); an absolute name is used as it is. A
  store package's main file is loaded by its absolute path (`load-store-package!`,
  `elisp-package-load`), and a library's own files are found through `load-path`, which
  `elisp-package-load` binds to its directory while it loads, so dropping the current
  directory broke none of them here: every Racket test and every test of `edom-lisp-host`
  and the integration tests passed with it (the round-11 note's breakage was not
  reproduced; what had been found first was the current directory's `helper.el`, refused
  while the library loaded and run unchecked as the owner when a function of the library
  loaded it later). `check-manifest!`'s second read of an owner file stays, a window only
  a writer of the owner's own directory has.
- **D55** Resolved (SEC-0174): what deferred work keeps is the request, not its principal.
  `RemoteInvocation` carries the chain (`chain`), which the host's invoke is held to
  (`Live::chain`, sent as the invoke's `chain`), so a Lisp command the core starts in a
  chain (a prompt's action, deferred work) runs in it; `LazyCall::chain` is the stub's and
  `run_lazy_call` runs `with_chain`; a mode body is due with its `Request`
  (`take_mode_bodies`, run by the session `with_chain`); an embark export of a prompt's
  candidates keeps its `opened_chain` and hands it on as the accepted prompt's. Keys that
  waited for a package's keymap while a request in a chain was served are not read again
  (they would run outside it), said as a guarded principal's are. Tested by R88's tests.
- **D56** Resolved (SEC-0174): the proof keeps when the front end read the key:
  `Engine::key_at`'s `received` goes through `Session::key_at` to
  `Editor::handle_key_read_at`, and `handle_key` reads the editor's clock, so the proof and
  the question use one clock; the typed-ahead guard and `AnswerOwnerQuestion` compare that
  time with the question's (`seen_at` plus the delay), so a key held in a macro's
  typeahead or behind a stall answers nothing it was read ahead of. A zero delay (a new
  editor) still guards nothing (grants-trust R27). Tested by R89's test.
- **D57** Resolved in part (SEC-0174): the owner's-key effect (`owner_key_effect`, which
  the prompts' typed-ahead guard and ssh's questions read) is never on while a guarded
  principal acts, so a guarded package's command the owner's key ran opens prompts that
  guard against typed-ahead keys and connects to hosts in the background; remote control's
  `command` grants are a `RequestKind` of `Editor::decide`
  (`RunByRemoteControlGrant`). Not built: the flag itself stays, set by the session and
  the editor around a key, and is not derived from the proof alone (a key read again, a
  macro's, must keep it, and a background invoke must not, which the proof does not yet
  tell apart); the pick's grant is still made in `lisp_read.rs`, not by `decide`; pages'
  events still run as `Core("edom")`, their questions decided by origin
  (`Principal::Page` is not made: a page's question opened as the page would run its
  action as the page, which the permission code does not expect). Risk: low; what is left
  is ambient state no other principal can now turn to its use.
- **D58** Resolved in part (SEC-0174): `Editor::run_command_as` replays the owner's proof it
  is given; the front end's `run_command` and `menu_command` mint theirs where they are
  called and run it as it is (`run_command_for`, private), so nothing native keeps a key's
  proof past its event. A Lisp invoke that goes to the background holds its key's proof
  read again from then on (`Live::started_by` replayed in `wait_for`), so its later
  requests pass R80 no more than the owner's runtime alone does. Not built: a Racket
  thread the owner's runtime starts during a foreground invoke, and an approved library's
  code on its call path, still make their requests for that invoke with its proof while it
  runs in the foreground (the host cannot tell them from the command's own requests).
  Risk: low; it lasts no longer than the key's command runs.
- **D59** Resolved (SEC-0174): `ScriptRun::advance` marks the editor's input as a
  script's (`Editor::set_scripted_input`); the front end's events then make the owner's
  proof read again, so `--script`'s keys, clicks and commands answer no owner-only question
  and run no command kept for his key. `--script-answers` (an argument whoever starts edom
  gives) makes the script stand for him again: edom's windowed tests (`just test-web`)
  answer uploads, downloads and extensions' grants, and pass it. Tested by R91's script
  tests and `shell/tests/script_keys.rs::a_script_given_the_owners_answers_answers_his_questions`.
- **D60** Resolved (SEC-0174) with [packages api](../packages/api.md) D11: `edom_api`
  names no `OwnerProof` (its `principal` module is `Principal` alone), so a package
  cannot call `OwnerProof::owner_runtime`; packages depend on `edom-core` only for their
  tests. Within the workspace, `owner_runtime` is still a public function the text check
  `core/tests/owner_proof.rs` holds to the Lisp host: the crates that can reach it are
  edom's own.
