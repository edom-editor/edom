# Grants and trust

## 1. Scope

What the owner has allowed, and how it is asked, kept and taken back:

- **grants**: what a principal other than the owner may do outside the editor (run a
  program, reach a host, use files below a directory, run fetched code of a content hash,
  run an external command), and the programs each core feature may run;
- **trusted directories**: where a project's own code (a build script, an `.envrc`, a
  repository's configuration) may run;
- the questions that grant either, the delay that keeps typed-ahead keys from answering
  them, and what each feature checks before it runs a project's code.

Not here: who the principal of a request is ([principals](principals.md)); how the choke
points apply grants and trust ([broker](broker.md)); `use-package`'s fetching and the
package-trust question (the packages' specification).

## 2. Terms

- **Grant**: a triple (package, kind, target). Kinds: `process` (target: a program as the
  package names it), `net` (a host), `file` (an absolute directory), `code`
  (`sha256:HEX`), `command` (a command name).
- **Saved grant**: kept for good in the grants file. **Once grant**: held in memory for one
  use. **Declined**: asked about and not granted this session. **Blanket**: every target of
  a kind, given to a principal by an owner's setting (`remote-control-grants`), never saved.
- **Declared kinds**: the kinds a `use-package` declaration's `#:grants` names for its
  package; a package without a declaration has none recorded and is held to none.
- **Core list**: for each core feature (a `Principal::Core` name), the programs it may run:
  file names, or absolute paths compared whole.
- **Resolved path**: a path with every symbolic link followed as far as the path exists, on
  the editor's file system, and the rest appended without `.` and `..` (`trust::canonical_with`).
- **Root**: a trusted directory (resolved). It covers itself and every path below it, by
  path components.
- **Question delay**: `Editor::question_delay`, how long keys are ignored once an owner-only
  prompt opens.

## 3. Interface

Commands:

| Command | Class | Keys | Contract |
|---|---|---|---|
| `list-grants` | `local` | none | Show `*grants*` (read-only): where grants are kept, the saved grants, each core list. |
| `revoke-grant` | `external` | none | Prompt "Revoke grant: " over the saved grants (each as `kind TAB package TAB target`), require-match; remove the one chosen and save. With none saved: error `not-granted` "No Lisp package has been granted anything". |
| `trust-directory` | `external` | none | Prompt "Trust directory: " with file completion, initial input the current project's root abbreviated, ending in `/`; the answer must be an existing directory; trusts it, kept. Takes no argument. |
| `untrust-directory` | `external` | none | Prompt "Stop trusting directory: " over the roots, annotated `kept` or `until edom quits`, require-match; stops trusting exactly that root. With none: `not-trusted` "No directory is trusted". |
| `list-trusted-directories` | `local` | none | Show `*trusted directories*` (read-only). |

Rust (`edom_core`): `Grants` (`allow_core`, `allow_core_path`, `set_core`, `disallow_core`,
`core_lists`, `set_declared`, `declares`, `set_blanket`, `has_blanket`, `take`, `allows`,
`saved`, `saved_of`); `Editor::grants`, `grant(grant, always)`, `revoke_grant`,
`take_new_grants`, `ask_for_grant(grant, who)`, `grant_question_pending`,
`grant_undecided`, `set_grants_file`, `grants_file`; `Trust` (`allows`, `resolve`,
`roots`, `declined`); `Editor::trust`, `is_trusted`, `trusted_or_ask(dir, reason)`,
`trust_directory(dir, save)`, `untrust_directory`, `untrusted_error(dir, what)`,
`set_trust_file`, `trust_file`, `trust_question_pending`; `Editor::set_question_delay`,
`set_monotonic_clock`; constants `QUESTION_DELAY` (500 ms), `TYPED_AHEAD` (`"ignore"`),
`grants::NOT_GRANTED` (`"not-granted"`), `trust::NOT_TRUSTED` (`"not-trusted"`), the
feature names `PICKERS` (`pickers`), `INPUT_METHOD`, `TERMINAL`, `EVIL_EX`, `CAFFEINATE`.
Packages reach `trusted_or_ask` through `edom_api` (`Ed::trusted_or_ask`).

Protocol (version 5): `access-refused` (runtime to core: package, kind `net`|`file`,
target) and `grant` (core to runtime: package, kind, target, always).

Shell flags: `--trust-file PATH`.

## 4. Behaviour

### Core lists

- **R1** `Principal::Core(feature)` MUST be allowed to run a program exactly when the
  feature's list holds the program's file name or the whole program string. Lists MUST
  start as: `pickers` {`rg`}, `evil-ex` {`sh`}, `caffeinate` {`/usr/bin/caffeinate`}. A
  native package's list is its manifest's programs and those its program-naming settings
  name, set while it is enabled (`set_core`) and removed when it is disabled
  (`disallow_core`). Opening a terminal MUST add the terminal shell to `terminal`'s list.
- **R2** `allow_core_path` and `set_core`'s paths MUST ignore a path that is not absolute;
  `allow_core` and `set_core`'s programs MUST store the file name only and ignore an empty
  one.
- **R3** A core refusal MUST be `ProcessErrorKind::Denied` ("the core (F) may not run P:
  it is not one of that feature's programs") and MUST NOT queue a question.

### Lisp grants

- **R4** `Principal::Lisp { package, .. }` MUST be allowed to run `program` exactly when
  `take((package, process, program))` holds; otherwise `ProcessErrorKind::NotGranted`
  ("Lisp command C of package P may not run X: the owner has not allowed it
  (list-grants)", or "Lisp package P ..." outside a command), and the editor MUST call
  `ask_for_grant` for that grant.
- **R5** A grant MUST cover a wanted one when package and kind are equal and: for
  `process`, `code` and `command` the targets are equal strings; for `net` they are equal
  ignoring ASCII case; for `file` the wanted target is at or below the granted one by path
  components (`Path::starts_with`: `/data/p` covers `/data/p/x`, not `/data/pq`).
- **R6** A setting that names programs (`SettingSpec::names_programs`) MUST be set only
  when its origin is the owner's (an init file, `customize-set-variable`, the front end);
  any other origin MUST be refused (`not-granted`, "... names a program edom runs, which
  only the owner sets ...").
- **R7** `take` and `allows` MUST be false when the package has declared kinds and the
  wanted kind is not among them (`code` is never refused this way). Otherwise `take` MUST
  be true when the package holds a blanket for the kind, a saved grant covers it, or a once
  grant covers it, and MUST remove the first covering once grant; `allows` is the same
  without removing. So `once` is one use (SEC-0112): for a `process` grant one start; for
  a `file` grant one run of one native file command ([principals](principals.md#R19)
  takes it); a `net` or `file` grant the runtime's guard enforces lasts until that runtime
  restarts (SEC-0070), since one Racket access is several checks of the guard.
- **R8** `set_blanket(package, kinds)` MUST replace the package's blanket kinds; an empty
  set removes them. Blankets MUST NOT be written to the grants file.

### Questions about grants

- **R9** `ask_for_grant(grant, who)`: when the package's declaration excludes the kind, the
  editor MUST NOT queue a question and MUST say "WHO may not WANTS: its use-package
  declaration has no WORD in #:grants". Otherwise it MUST queue nothing when the grant is
  allowed, declined, or already queued.
- **R10** A queued grant question MUST be asked only between commands or after background
  work, when no prompt is open and no key sequence is half typed, and only once no trust
  question waits (order: trust, packages, package fetches, package trust, grants, web
  certificates). A grant allowed meanwhile MUST be dropped unasked.
- **R11** When asked, the grant MUST be marked declined first, so leaving the prompt is a
  `no` until edom quits. The prompt MUST be "WHO wants to WANTS. Allow it? ", where WANTS is
  `run T`, `reach T on the network`, `read and write files in T`, `run its code with
  content T` or `run the external command T`; candidates `no` (first, so `RET` declines),
  `once`, `always`; require-match; owner-only ([principals](principals.md#R26)).
- **R12** `once` MUST add a once grant and say "P may WANTS once"; `always` MUST add a
  saved grant, save the file and say "P may WANTS from now on (revoke-grant)"; any other
  answer MUST say "P may not WANTS; not asked again until edom quits". `grant` MUST clear
  the grant's declined mark, and `always` MUST also remove an equal queued question.
- **R13** Every grant answered (and, once the grants file is read, every saved `net` and
  `file` grant) MUST be handed to the host (`take_new_grants`), which sends `net` and
  `file` grants to a runtime of protocol 5 or later as `grant`; other kinds stay in the
  core.
- **R14** An `access-refused` from the runtime MUST become `ask_for_grant` for
  (package, kind, target) with who "Lisp package P", only for kinds `net` and `file`, a
  non-empty target and a package the host loaded ([principals](principals.md#R5)).
- **R15** `revoke-grant` MUST remove only a saved grant; a once grant or a blanket is not
  offered.

### The grants file

- **R16** The grants file MUST be text: the first line
  `# edom: what the owner granted Lisp packages (list-grants, revoke-grant). Written by edom.`,
  then one line per saved grant, `KIND TAB PACKAGE TAB TARGET LF`, sorted by (package,
  kind, target) as `Grant`'s `Ord` sorts. A grant whose package or target is empty or holds
  TAB, LF or CR MUST NOT be written. When the seal is `Ready` the text is sealed (R18).
- **R17** Reading MUST skip lines starting `#` and blank lines, split each other line at
  the first two TABs, and skip a line with fewer than three fields or an unknown kind. At
  most 1 MiB (2^20 bytes) is read.
- **R18** The grants file MUST be read only once the seal is settled
  ([`web_seal_settled`]): while it is `Waiting` nothing is read or written, and grants
  given meanwhile are kept in memory and written when it settles, together with what the
  file held. With the seal `Ready`, the file MUST be opened with `FileSeal::open_new`: a
  file whose tag does not hold, is older than the newest written, or (R18a) has no tag,
  MUST NOT be used, and the editor says "The grants to Lisp packages in FILE were not used:
  WHY". With the seal `Off` the file is read and written as plain text. With the seal
  `Unavailable` it is not read, and a save fails with "The grants were not saved: there is
  no key this run (WHY)".
- **R19** The file MUST be written with `write_private` (a new temporary file of mode 0600
  in the same directory, renamed over the old one), after `keep_backups` when the seal is
  settled. With no grants file set (the default; measured and scripted runs) grants are
  kept in memory only.

### Trusted directories

- **R20** `Trust::allows(dir)` MUST be false for a relative `dir`; otherwise true exactly
  when the resolved `dir` is at or below a saved or session root.
- **R21** Trusting `dir` MUST store its resolved path (replacing an equal root), as saved
  or for the session, and MUST clear every declined mark at or below it, and every queued
  trust question whose root is at or below it; then the features that waited start
  (`packages_trust_changed`).
- **R22** Untrusting MUST remove only a root equal to the resolved `dir`, not one above
  it; then the features are told (`packages_trust_changed`, before the trust file is
  written). Programs already running there keep running unless their feature stops them
  (the language servers stop, [lsp](../packages/lsp.md#R38)).
- **R23** `trusted_or_ask(dir, reason)` MUST return true exactly when `dir` is trusted,
  and MUST NOT wait. When `dir` is relative, or at or below a declined directory, it MUST
  return false and queue nothing. Otherwise it MUST add `reason` to a queued question whose
  root covers the resolved `dir` (once per distinct reason), or queue a new question whose
  root is the resolved project of `dir` (`project_of(dir)` when `dir` is under it, else
  `dir`), and return false.
- **R24** A queued trust question MUST be asked when no prompt is open and no key
  sequence is half typed; a root trusted meanwhile is dropped unasked. When asked, the root
  MUST be marked declined first. The prompt MUST be "SHOWN is not trusted: R1; R2.[ BELOW][
  WIDE][ ONLY] EVERY Trust it? " (SHOWN the root abbreviated with `~`; BELOW as R64, WIDE
  and ONLY as R63, EVERY as R62); candidates `no` (first), `yes`, `session`, and `project`
  as R63 says; require-match; owner-only. `yes` trusts it saved and says "Trusted SHOWN"
  (with R64's sentence when it is not a project); `session` trusts it for the session and
  says "Trusted SHOWN until edom quits"; any other answer says "SHOWN stays untrusted until
  edom quits".
- **R25** The trust file MUST be text: the first line
  `# edom: directories whose code may run (trust-directory). One absolute path per line, a tab, and when it was trusted (seconds since 1970, UTC).`,
  then each saved root (session roots never), sorted, one per line, followed by a TAB and
  when it was trusted (R64), in decimal seconds since the Unix epoch. A line with a TAB
  whose time is not an integer MUST be skipped; a line with no TAB is an older edom's, its
  root taken as trusted when it is read, and the file written again with the times
  (SEC-0176). When the seal is
  `Ready` the text is sealed (purpose `trusted-directories`, SEC-0109). Reading MUST trim
  each line, skip empty lines, lines starting `#` and paths that are not absolute, resolve
  the rest, and replace the saved roots with them (roots saved while the file was unread
  are kept and the file written); at most 1 MiB is read. A missing file MUST trust nothing;
  any other read error, or a file that does not open (R31), MUST trust nothing and fail
  `set_trust_file` (or, read once the seal came, say in the echo area) with `not-trusted`
  ("Cannot read the trusted directories from FILE: WHY[; it was moved to ASIDE]; nothing is
  trusted until you trust it again (M-x trust-directory)"). Writing MUST create the parent
  directory, keep backups (FILES-0017) once the seal is settled, and use `write_sealed`
  (`write_private`, mode 0600). The file MUST NOT be seeded: nothing is trusted until the
  owner says so.
- **R26** The app's trust file is `~/Library/Application Support/edom/trust` unless
  `--trust-file` names another; a measured, scripted or timed run without the flag MUST
  keep trust in memory only. The shell MUST call `wait_for_trust_file` when it builds the
  editor and `set_trust_file` after the web host has said whether the seal comes (beside
  `set_grants_file`).
- **R31** (SEC-0109) The trust file MUST be read only once it is named and the seal is
  settled. Until then (`trust_file_unread`) no saved root is trusted, no question is asked
  (R10's questions all wait), and `untrust-directory` MUST be refused (`not-trusted`, "The
  trusted directories are not read yet ..."); a question queued meanwhile is asked after the
  read only if its root is still untrusted (R24), and the features that waited start
  (`TrustChanged`). With the seal `Ready` the file MUST be opened with `FileSeal::open`: a
  file with no tag is taken only while no sealed trust file was ever written (an older
  build's), MUST then be sealed at once, and the echo area MUST name its directories ("The
  trusted directories in FILE were kept plain by an older edom and are sealed now; check
  that each is yours (list-trusted-directories): ..."). A missing file MUST be written
  sealed and empty at once. A file whose tag does not hold, is older than the newest, or has
  no tag after a sealed write MUST NOT be used and MUST be moved aside
  (`FILE.broken-SECONDS`), never written over; one that cannot be moved is not written this
  run. With the seal `Unavailable` it is neither read nor written nor moved.

### Bounds on questions and what they show

- **R32** The queue of grant questions MUST hold at most 8 questions per package and 64 in
  all. An `ask_for_grant` past either bound MUST queue nothing, MUST mark nothing declined,
  and MUST say once per package and session "P asked for more than the owner can answer;
  its other requests are refused without asking until edom quits"; from then on that
  package's `ask_for_grant` queues nothing for the session. The trust queue MUST hold at
  most 64 roots, each with at most 8 distinct reasons (more are dropped); past that a
  `trusted_or_ask` returns false and queues nothing.
  (Bug class: a guarded package that names a new target per request, or a repository
  with many nested projects, holding the owner in a chain of questions.)
- **R33** A question MUST show every name another principal chose (the package name, a
  grant's target, a trust question's root and a feature's reason when it quotes a command
  line) through `unicode::shown_name`: control characters and the format characters of
  SEC-0087 removed, at most 200 characters, longer ones cut and ending in `…`. The grant
  granted, kept and compared MUST be the exact target, not the shown one; when the two
  differ the question MUST also say "(the name holds characters that are not shown)". What
  is said once it is answered, and the refusal of a `use-package` declaration, MUST name
  them cleaned the same way.
- **R34** A `file` grant's target MUST be absolute and normal before it is asked about or
  kept: resolved as `Trust::resolve` resolves (links followed as far as the path exists, no
  `.` or `..` component). A target that is not absolute MUST be dropped without asking.
  The question names the normal form. (A runtime's `access-refused` names the unresolved
  parent, which may read `/Users/me/pkg/../../..`.)
- **R35** Reading the grants file MUST skip a line whose target does not fit its kind: a
  `file` target that is not absolute or not normal (R34), a `net` target holding `/`, `:`
  past a port, white space or a control character, a `code` target not of the form
  `sha256:` followed by 64 lower-case hexadecimal digits, a `process` or `command` target
  holding a control character. A skipped line is dropped at the next write.
- **R36** A trust root whose path holds LF, CR or another control character, is not valid
  UTF-8, or starts or ends with white space MUST NOT be written to the trust file: it is
  trusted for the session only, and the echo area says "SHOWN is trusted until edom quits:
  its name cannot be kept in the trust file". (Bug class: one root written as two lines.
  A directory `x⏎/Users/me` trusted and saved would be read back as `/Users/me`, and every
  project under the home directory would run its code unasked.)

### Who may change grants and trust

- **R37** `trust-directory`, `untrust-directory` and `revoke-grant` MUST run only for the
  owner: while an acting principal is set ([principals](principals.md#R17)), for remote
  control too whatever its `external` capability, a command grant or the owner's yes for
  the request, they MUST be refused (`effect-denied`, "P may not run NAME: only the owner
  changes what is trusted and granted") without asking. Their prompts MUST be owner-only
  ([principals](principals.md#R26)), so that a key the owner typed answers them. No
  protocol request and no setting changes a grant, a blanket or a trust root, except the
  owner's `remote-control-grants`.
- **R38** A `once` grant MUST be used up by the check that takes it
  ([broker](broker.md#R11) step 3 or 4), whether or not the start then passes the later
  steps and the system starts the program: a use is an attempt (fail closed).
- **R39** `Grants::take` MUST find and remove a covering once grant under one hold of the
  grants mutex: two starts racing for one once grant MUST NOT both be allowed.
- **R40** A feature's `trusted_or_ask` that returned true MUST NOT let a program start by
  itself: the choke point checks trust again when the program starts
  ([broker](broker.md#R11) step 2), so a directory untrusted between the feature's check
  and the start refuses the start. A program already started keeps running (R22).

### The state of a question

- **R41** A grant question MUST move only along: *queued* (in the queue, not declined) →
  *asking* (removed from the queue, marked declined, the owner-only prompt open, its serial
  kept) → *answered* (`once`, `always`, or anything else: R12). Leaving the prompt (`C-g`,
  another window, the prompt closed by anything) MUST leave the grant declined until edom
  quits. When the prompt cannot open (another prompt opened first), the question MUST go
  back to the head of the queue and its declined mark MUST be removed. A question whose
  grant is allowed when its turn comes MUST be dropped unasked (R10). The same holds for a
  trust question with *declined* on its root (R24).
- **R42** While any file that holds what the owner allowed is unread (the trust file,
  R31; the grants file, R18; the owner libraries' approvals,
  [principals](principals.md#R72)), no question of R10's order MUST be asked; the questions
  queued meanwhile wait and are asked afterwards, each only if still undecided.

### Persistence

- **R43** A run whose seal is `Off` (no key in this run) MUST NOT read or write the
  owner's grants file, trust file or approvals of owner libraries: it keeps grants and trust in memory, as a measured
  run does, and says once "The grants and the trusted directories are kept until edom quits:
  this run has no key to check them". Only a run with the seal `Ready` reads them; a test
  names its files with a test seal. (Bug class: a planted plain file taken by a run that
  the owner or any process of his starts with `--no-web`, `--dev-lisp`,
  `--web-inspectable` or `--web-extension-apps`.)
- **R44** A grants file that cannot be read for any reason but its absence (larger than
  1 MiB, a FIFO or device, permission refused, a tag that does not hold) MUST NOT be used,
  MUST be said ("The grants to Lisp packages in FILE were not used: WHY"), and MUST be
  moved aside (`FILE.broken-SECONDS`) before the first write of the run; one that cannot be
  moved MUST NOT be written over this run (grants are then kept in memory and the echo area
  says so at the first save).
- **R45** Every write of the grants or trust file MUST be whole or not at all
  (`write_private`'s temporary file and rename, [broker](broker.md#R3)); a failed write MUST
  leave the previous file as it was and say why; the backups (FILES-0017) are taken before
  the rename. The body MUST be valid UTF-8; reading MUST refuse (R44) a body that is not,
  rather than read it with replacement characters.

### Keys typed ahead of a question

- **R27** While an owner-only prompt is open and less than the question delay has passed
  since it opened (by the editor's monotonic clock), `handle_key` MUST ignore the key,
  return `KeyOutcome::Ran { command: "ignore" }`, and say "A question only you answer just
  appeared: keys typed as it appeared are ignored". The delay MUST be zero in a new editor;
  the app MUST set it to `QUESTION_DELAY` (500 ms) when it opens a window.
- **R46** The delay MUST be timed from the opening of each owner-only prompt (its own
  `opened` time, not the first question's), and a key it ignores MUST be dropped, never
  kept to be handled after the delay. Key repeat of a held key is a key like any other.
- **R47** Only a key from the front end's keyboard counts as typed by the owner (R26 of
  [principals](principals.md#R26)): a key a remote-control request sends (`keys`), a key
  sequence Lisp replays (`execute-kbd-macro`, a keyboard macro run by a guarded principal)
  and a scripted run's key MUST NOT answer an owner-only prompt, unless the run was started
  with `--script-answers`, by which whoever starts edom says the script stands for the owner
  (edom's own windowed tests; [shell app](../shell/app.md)).

### What each feature checks before running a project's code

- **R28** Each feature below MUST call `trusted_or_ask` on the editor's thread before it
  starts the program, and MUST mark the program `runs_code_from(DIR)` so that the choke
  point refuses it in an untrusted `DIR` even if the first check is skipped
  ([broker](broker.md#R6)):

  | Feature | DIR | Reason given |
  |---|---|---|
  | `lsp` (every configured server) | the server's root | per server, e.g. "rust-analyzer would run its build scripts and proc macros" |
  | `envrc` (direnv) | the `.envrc`'s directory | "direnv would load its .envrc" |
  | `vc` (git, jj) | the repository | "jj and git would run what its configuration names" |
  | `agda` | the file's directory | "Agda would check its files, which runs their macros" |
  | `helia` (CLI, `serve`, `build`, `sync.sh`, daemon calls) | the helia root | `HELIA_TRUST_REASON` |
  | evil `:!CMD` | the buffer's default directory | ":! would run a shell command" |
  | `terminal-run` | the given or default directory | "terminal-run would run `LINE' there" |
  | `edom-latex` (latexmk, tectonic; a guarded Lisp package since decision 0191, its reason said as its own, control-library R142) | the master's directory | "edom-latex: PROGRAM would run the document's TeX and the project's latexmkrc" (edom-latex's spec R30) |

  A plain terminal (no command line) and the input method's `agda` run no project code and
  MUST NOT ask. A refused feature answers `untrusted_error`: `not-trusted`, "SHOWN is not
  trusted, so WHAT does not run there (M-x trust-directory)".
- **R29** `envrc` MUST give a child started in an untrusted directory no project
  environment, and report `ProjectEnvStatus::Untrusted`.
- **R30** A fetched package's code MUST run only with a `code` grant for its content hash
  (`sha256:HEX`); its other grant kinds are limited to its declared kinds (R7).

### Hardening, second pass (2026-11-21)

- **R48** *Where a key came from is recorded, not inferred.* Built in permission step 3
  (SEC-0171): the key's source is its request's `Principal` (an `OwnerProof` a front-end
  event made, read again for a replayed key; principals R75, R81), and `decide`'s
  `AnswerOwnerQuestion` reads it. R47 MUST be decided on the
  key's source, carried with the key from where it entered the editor: the front end's
  keyboard (and the clicks and menus of `spec/shell/app.md`) is the owner's; a key a
  remote-control request feeds, a key replayed after a package's keymap arrived
  ([principals](principals.md#R49) item 2), and a key of a scripted run are not. Accepting
  an owner-only prompt (`refuse_unless_owner`) MUST check that source. That the accepting
  command ran from some key (`Invocation::last_key`, [principals](principals.md#R26)) is
  necessary and not sufficient: today R47 holds for remote control only because its keys
  are refused while an owner-only question is open
  ([remote-control](../platform/remote-control.md) R28.4, R33.1, R92) and because of the
  question delay (R27).

### Hardening, third pass (2026-11-22)

- **R49** *The delay counts from when the owner can see the question.* R27's delay MUST be
  timed from the latest of: the prompt's opening, edom becoming the active application,
  the frame that shows the prompt becoming the key window, that frame coming back from
  being minimized, hidden or on another Space, and the screen being unlocked or the
  machine waking. Keys typed before that moment plus the delay are ignored (R46). Without
  this, a question opened while edom is in the background (a remote-control request's
  `Allow it?`, a trust question a project's timer queued) is answered by the first keys
  the owner types when he switches back to edom with `Cmd-Tab`: in evil's normal state
  `y` then `RET` takes `yes`. The clock is the editor's monotonic clock (on macOS it stops
  while the machine sleeps, which R49's wake clause covers). (D17.)
- **R50** *A trusted root is a directory, not only a name.* Trust is kept by path (R21,
  R25); a directory deleted and made again at that path, or another volume mounted under
  the same `/Volumes/NAME`, is trusted with it. `trust-directory` and `trust_directory`
  MUST refuse a path that is not an existing directory (the command does; the Rust API
  must too). The trust file SHOULD keep, beside each root, the directory's identity (the
  volume's UUID and the directory's file id, or its device and inode) and a root whose
  directory's identity changed SHOULD cover nothing until the owner trusts it again
  (`list-trusted-directories` showing it as `moved or made again`). Until that is built,
  the reference MUST say that untrusting a directory before deleting it is the owner's
  part. (D18.)
- **R51** *Spellings.* `allows`, `declined`, `remove` and the question queue's covering
  root MUST compare resolved names as [broker](broker.md#R59) says. A name's part that does
  not exist keeps the spelling it was given, so: a declined mark or a queued question for a
  directory that does not exist yet MUST NOT be what keeps a question from being asked once
  it exists under another spelling, and a root that does not exist when the trust file is
  read is kept by its exact text (R25) and covers only that spelling until it exists again.

Clocks (no rule needed): the question delay (R27, R49) and the queue bounds (R32) use the monotonic clock
only; the move-aside names (`FILE.broken-SECONDS`) use wall time and never replace a file
(`free_name`, `core/src/fs.rs:828-841`), so a clock set back is harmless there.

### Hardening, fourth pass (2026-11-22)

- **R52** *A grants file of another build keeps what this one does not know.* Reading MUST
  keep, beside the grants it takes, each line it skips because its kind is not one this
  build knows or its target is not of the form this build checks (R17, R35), and writing
  MUST write those lines back as read (after the known grants), so that a grant kind a
  newer edom added (`page`, 2026-11-22) survives a run of an older edom and is there again
  when the newer one runs. A line of a kind this build knows whose target does not fit MAY
  still be dropped. (D19.)
- **R53** *A saved root is not moved by a link.* A root read from the trust file was
  resolved when it was trusted (R21). Reading MUST NOT follow a symbolic link that now
  stands at the root's own path or at one of its components to another directory: such a
  root MUST cover nothing until the owner trusts it again, and the file MUST keep it as
  written. Otherwise a trusted project deleted and replaced by a link
  (`~/code/proj -> ~/Downloads/x`) carries the trust to the link's target, and the next
  write saves the target as trusted for good (R50 is the same for a directory made again
  in place). (D20.)

### Hardening, fifth pass (2026-11-22)

- **R54** *A remote root is trusted by its canonical name or not at all.* Trusting a
  remote directory (`trust-directory`, a question's answer) MUST wait for its canonical
  name (every hop's user and port from `ssh -G`, the home resolved by the agent,
  [remote-files R10](../platform/remote-files.md#R10), R109) and keep that; a typed name
  that is not yet canonical (`/ssh:devbox:~/repo`) MUST NOT be kept in memory as a root or
  written to the trust file, and MUST NOT be said trusted. Otherwise the owner is told the
  directory is trusted while the root covers nothing (`RemoteName::covers` needs every
  hop's user), and the next read of the file drops the line (R113 of remote-files).
- **R55** *A host's names never widen a local grant.* A `file` grant's target and the
  path it is asked to cover MUST be compared as `FileName`s parsed once: a local target
  covers only local paths whose text does not look remote (remote-files R1), a remote
  target only remote names by R111 of remote-files; a wanted path whose text looks remote
  but is not a remote name edom takes (R3's refusal) MUST be covered by nothing. A
  question for a remote name MUST name the host as remote-files R115 says.
- **R56** *A program's question says what the program can do* (the owner's answer of
  SEC-0168). A question about a `process` grant MUST say after what is wanted that the
  program runs as the owner: "PROGRAM can run any program as you." for a program that runs
  what its arguments, configuration or directory say (shells and interpreters, build
  tools, version control, `env`, `xargs`, `find`, `rg`, `ssh`, `sudo`, `open`, `awk`,
  `sed`, editors), "Even so, PROGRAM can run any program as you." when the grant names its
  arguments, and "PROGRAM runs as you, with all your rights." for any other. The trust
  question's list of a declaration's grants says the same in parentheses.
- **R57** *A program grant may name its arguments.* A `process` grant's target MUST be
  either the program (every argument) or `PROGRAM #:args (PATTERN ...)`, each pattern a
  string matched exactly, `_` (any one argument) or `...` (any further arguments, last
  only), as a declaration writes it (`#:grants ((process "git" #:args ("status" ...)))`,
  sent as `("process" "git" "#:args" ("status" ("rest")))`, `("any")` for `_`). A run MUST
  be covered only by a grant for the whole program or one whose pattern matches its
  arguments; a target written badly is no grant (R35). A refusal asks for the whole
  program.
- **R58** *Picking a file grants it* (the powerbox; the owner's answer of SEC-0168). A
  file a guarded package's file prompt (`read-file-name`; `#:to-write #t`, protocol 25's
  kind `file-for-writing`, to write it as well) is answered with MUST be granted to that
  package for the session, with no question, only when the prompt was accepted by a key,
  click or menu of the owner's read at least the question delay after the prompt opened:
  to read it, and to write it too when the prompt asked so. It is reached through a handle
  on the file's directory by its name only (broker R80), shown by `list-grants` ("Files you
  picked in a package's prompt, this session") and taken back by `revoke-grant`; it is
  never kept in the grants file. The package's own acceptance, a key read again, a key
  typed ahead, a directory prompt and another package get nothing. A pick holds for a
  package that shares the sandbox and whatever its declaration says, since it is the
  owner's act on one file (principals D50, D51).

- **R59** *A pick is what the input showed* (R58; principals P8). The file R58 grants
  MUST be the path the prompt's input held when the owner accepted it: a package's
  `default` (Emacs's DEFAULT-FILENAME, returned when the input is left as it started)
  MUST grant nothing unless the owner put it in the input himself (`M-n`), and a prompt
  asked again after "[No match]" MUST keep no default. The prompt MUST show the directory
  it will grant in, after the package's label, whatever text the package gave.
- **R60** *A file grant near trusted code says so.* A `file` question for a directory that
  is trusted (R20), or below or above one, MUST say that the package could change code
  edom runs as the owner there ("PACKAGE could change code edom runs as you in DIR: its
  build files and version control's configuration."), as R56 says it of programs.
- **R61** *R56's list is the programs that run others.* The comparison of R56 MUST be on
  the program's file name ASCII-case-insensitively (APFS is), and its list MUST include
  every program that runs another named by its arguments, configuration or environment:
  among them `tar`, `pandoc`, the TeX engines and `latexmk`, `tectonic`, `rsync`, `scp`,
  `sftp`, `fd`, `gh`, `go`, `nice`, `timeout`, `nohup`, `caffeinate`, `xcrun`, `arch`,
  `script`, `tmux`, `screen`, `watch`, `parallel`, `gpg`, `zip`, `man`, `magick`,
  `convert`, `pip`, `uv`, `uvx`, `brew`, `launchctl`. A program R56 does not know is asked
  about as one that can run any program, not as one that cannot.

### Hardening, twelfth pass (2026-11-28): what a stranger's files reach

The attacker here is content the owner opens (a cloned repository, an unpacked archive, a
file from the Finder) while he runs the default configuration and has trusted nothing for
it. Every feature that runs a project's code was found gated by R28 and the choke point;
what follows is about the question itself, which is where such content is turned into
code that runs.

- **R62** *A yes is consent to every feature.* Built (SEC-0176): EVERY is "Trusting it
  lets all of these run its code: language servers, LaTeX builds, Agda, helia, git and jj,
  :! and terminal-run, and direnv once you allow it."; the echo area's line is "SHOWN is
  trusted, so REASON" with REASON's first " would " read " can ", said once per root and
  feature a session, not for the features the answered question named nor for a root the
  host or a test trusted (`Editor::trust_directory`), and kept in `*Messages*`. Trust is kept per directory, not per feature
  (R20): once a root is trusted, every feature of R28 runs its code there without asking
  again. The trust question MUST therefore say so, whatever reasons are queued: after the
  reasons it MUST say that trusting lets every feature run the directory's code from now
  on, naming them ("Trusting it also lets language servers, LaTeX builds, Agda, helia,
  git and jj, and direnv once you allow it, run its code"), so that a yes given for one
  narrow-looking reason ("jj and git would run what its configuration names", for a
  repository the owner only cloned) is not taken for a yes to that reason alone. A later
  feature that starts under that trust for the first time in the session SHOULD say so in
  the echo area once ("rust-analyzer runs in ~/x, which you trusted").
- **R63** *A root wider than the file's project says so.* Built (SEC-0176): WIDE is
  "SHOWN WHAT: trusting it trusts every project in it." (WHAT: "is your home folder",
  "holds your home folder", "is the whole disk", "is a whole disk", "is your downloads
  folder", "is your desktop", "is your documents folder", "is a temporary folder"), or,
  when the root only holds the asking directory's nearest project below it, "Trusting it
  trusts every project in it."; ONLY is "project trusts only NEARER." and the answer
  `project` trusts NEARER (kept) and takes back the root's decline, so that another project
  below it is asked about on its own. NEARER is the nearest directory at or above the
  asking one and below the root that holds `.jj`, `.git` or a marker; for a wide root, else
  the asking directory itself, never a wide one. `project` is the first answer for a wide
  root and the last otherwise. `trust_root_for` proposes the
  nearest directory holding `.jj` or `.git`, before a nearer one holding a project marker
  (R23, `project_of`). When the proposed root is the home directory, a directory above it,
  `/`, a volume's root (`/Volumes/NAME`), or one of `~/Downloads`, `~/Desktop`,
  `~/Documents` or the temporary directory, or when it is above the nearest directory that
  holds a project marker (`Cargo.toml`, `package.json`, ...) of the file that asked, the
  question MUST say that it would trust every project below that root, present and
  future, and SHOULD offer the nearer directory as a fourth answer (`this project only`,
  trusting the nearest marked directory or the file's own). `yes` MUST NOT be the answer a
  key typed before the question could reach (R27 holds). (Bug class: an owner whose home
  directory is a dotfiles repository opens `~/Downloads/x/src/main.rs` and is asked "~ is
  not trusted: rust-analyzer would run its build scripts and proc macros. Trust it?";
  `yes` trusts every directory he has.)
- **R64** *A trusted parent does not vouch for what arrives later.* Built (SEC-0176):
  `Trust::allows` (and so the choke point) is false for a directory at or below a
  directory strictly below the root that holds `.jj`, `.git` or a marker and was made
  (`Metadata::created`, the birth time in whole seconds) after the root's time, unless
  another root covers it; such a project is the question's root, and BELOW is "It was made
  in ROOT after you trusted that, so it is asked about on its own.". A file system that
  keeps no birth time covers as before. "Trusted SHOWN" is followed, for a root that is not
  itself a project, by ". It is not one project: the projects in it now may run their code,
  and one put in it later is asked about first". A root covers
  everything below it (R20), including repositories cloned or unpacked into it after it
  was trusted, whose code then runs on the first visit of a file with no question (a
  language server's build scripts, `zls`'s `build.zig`, `lake serve`'s `lakefile.lean`).
  The trust file SHOULD keep, beside each root, when it was trusted, and a directory below
  a root that holds `.git`, `.jj` or a project marker made after that time (its birth time,
  `st_birthtime`) SHOULD be asked about as a root of its own the first time a feature
  would run its code there, the question saying which trusted root it is below. Until
  that is built, `trust-directory` and the trust question MUST say, when the root is not
  itself a project (R63's marker test) or holds more than one, that "projects you put
  under it later will run their code unasked", and the reference MUST say it.

- **R65** *A package the owner trusts everywhere.* The setting `trusted-code-packages`
  (owner-only, default empty) names Lisp packages whose programs may run a project's code in
  any directory. For such a package the Lisp's `trusted-or-ask` MUST answer true and queue no
  question, and the choke point MUST NOT refuse its runs for want of trust in the directory,
  unless another package that the setting does not name is behind the run. It gives nothing
  else: the package runs only the programs it was granted, `Trust::allows` and every other
  feature (direnv, git, language servers) answer as before, and no directory becomes trusted.

Clocks (R64): the birth time and the trust time are wall time (UTC); a clock set back
can only make a new directory look older than its root, which asks less, never more, and
is accepted.

## 5. State and persistence

- In memory (`Grants`, shared by every copy of the process choke point): core lists, saved,
  once, declined, declared, blanket. Editor: queued questions, the open question with its
  prompt serial, answers not yet handed to the host, whether the file waits for the seal.
- In memory (`Trust`, shared likewise): saved roots, session roots, declined directories;
  the file system paths are resolved on.
- On disk: the grants file (R16 to R19), default `~/Library/Application Support/edom/grants`
  in the app; the trust file (R25, R26, R31), sealed beside it. An unreadable grants file is
  not used and the echo area says so (R18); an unreadable trust file trusts nothing, is said
  and is moved aside (R31).
- Each write of either file, once the seal is ready, reads it again and applies only what
  this run added and removed since it last read or wrote it to what the file holds now,
  which then is what this run keeps too: two runs on one file (no one-edom lock,
  spec/shell/app.md#R115) never write back what the other removed. A file that does not
  read at that moment is written with what this run holds (SHELL-0007).

Grammar of the grants file body (before the seal's tag line):

```
file   = header LF *( line LF )
header = "# edom: what the owner granted Lisp packages (list-grants, revoke-grant). Written by edom."
line   = kind TAB package TAB target
kind   = "process" / "net" / "file" / "code" / "command"
package, target = 1*( any character but TAB, LF, CR )
```

## 6. Errors

| Kind | Message | When |
|---|---|---|
| `process-denied` on the wire (`Denied`) | "the core (F) may not run P: it is not one of that feature's programs" | R3 |
| `process-denied` on the wire (`NotGranted`) | "Lisp command C of package P may not run X: the owner has not allowed it (list-grants)" | R4 |
| `not-granted` | "... names a program edom runs, which only the owner sets ..." | R6 |
| `not-granted` | "No Lisp package has been granted anything" | `revoke-grant` with none |
| `not-granted` | "\"A\" is not a grant" | `revoke-grant` given a malformed line |
| `not-trusted` | "SHOWN is not trusted, so WHAT does not run there (M-x trust-directory)" | R28 |
| `not-trusted` | "No directory given" / "SHOWN is not a directory" | `trust-directory` |
| `not-trusted` | "No directory is trusted" | `untrust-directory` with none |
| `not-trusted` | "Cannot read the trusted directories from FILE: E" / "Cannot make DIR: E" / "Cannot write FILE: E" | R25 |
| `not-trusted` | "The trusted directories are not read yet (the key that seals them is being read); try again in a moment" | R31, `untrust-directory` |
| message | "The trusted directories in FILE were kept plain by an older edom and are sealed now; check that each is yours (list-trusted-directories): DIRS" | R31 |
| message | "The grants to Lisp packages in FILE were not used: WHY" | R18 |
| message | "The grants were not saved: WHY" | R18, R19 |
| message | "P asked for more than the owner can answer; its other requests are refused without asking until edom quits" | R32 |
| `effect-denied` | "P may not run NAME: only the owner changes what is trusted and granted" | R37 |
| message | "SHOWN is trusted until edom quits: its name cannot be kept in the trust file" | R36 |
| message | "The grants and the trusted directories are kept until edom quits: this run has no key to check them" | R43 |

## 7. Security

The questions are the only way a principal other than the owner gains anything: they are
owner-only (Lisp cannot accept or edit them, [principals](principals.md#R26),
[principals](principals.md#R27)), asked at most once per session (R11, R24), and keys
typed as they appear are ignored (R27). The untrusted inputs are a package's names for
programs, hosts and directories (shown verbatim in the question), the runtime's
`access-refused` (R14: only for packages the host loaded), and the grants and trust files,
which a process of the owner's user can write: both are sealed (R18, R31), so a change made
outside edom is not taken. A trust file of an older build is taken once (R31) and its
directories shown to the owner.

Bounds on what reaches the owner: at most 8 grant questions per package and 64 in all, 64
trust roots (R32); names shown cleaned and cut at 200 characters (R33); the grants and
trust files at most 1 MiB each (R17, R25). Only the owner, by a key, changes a grant or a
root (R37, R47); a run without a key reads neither file (R43).

A process grant is a code-execution grant for any program that interprets its arguments,
configuration or input (`git`, `sh`, `curl`, `env`, an interpreter). A guarded package's
programs run in the owner's environment ([broker](broker.md#R38)), and it never runs
edom's own `edom-ptyd` or `edom-ctl` ([broker](broker.md#R39)).

## 8. Performance

`Grants::take` and `Trust::allows` run on whatever thread starts a program, under one
mutex each; `allows` resolves its path (system calls: one `canonicalize` per missing
component). Neither may block on anything else. No bench measures them.

On the editor's thread: `trusted_or_ask` resolves at most two paths (R23), each at most one
`canonicalize` per component; a question's text is at most R33's 200 characters per name;
the queues hold at most R32's counts, so `grants_ask_next` and `trust_ask_next` scan at
most 64 entries. Reading either file (at most 1 MiB, R17, R25) and opening its seal run on
the editor's thread once per run. No bench measures these.

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `core/src/grants.rs::core_features_run_their_own_programs_only`, `::caffeinate_runs_usr_bin_caffeinate_and_nothing_else`, edom-helia's a_program_is_granted_by_the_owners_setting_and_never_by_a_package |
| R2 | `core/src/grants.rs::caffeinate_runs_usr_bin_caffeinate_and_nothing_else` (relative path) |
| R3 | edom-lsp's a_core_feature_runs_only_its_own_programs |
| R4 | `core/src/grants.rs::a_lisp_package_runs_what_it_was_granted`, `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it`, `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it` |
| R5 | `core/src/grants.rs::file_grants_cover_what_is_below_and_the_file_round_trips` |
| R6 | edom-helia's a_program_is_granted_by_the_owners_setting_and_never_by_a_package, edom-helia's a_fetched_packages_code_cannot_name_a_program_and_the_owners_can |
| R7 | `core/src/grants.rs::a_lisp_package_runs_what_it_was_granted` (once), `core/tests/principals.rs::a_once_file_grant_is_one_command_run`; declared kinds unchecked here (packages' tests) |
| R8 | `core/src/grants.rs::a_blanket_replaces_the_last_and_is_never_written` |
| R9 | `core/tests/grants.rs::once_is_one_start_and_no_is_not_asked_again` (declined); the declaration message unchecked |
| R10 | `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it` (asked between commands); the order unchecked |
| R11 | `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it`, `::once_is_one_start_and_no_is_not_asked_again` |
| R12 | as R11 |
| R13 | unchecked |
| R14 | `lisp/runtime/tests/package-test.rkt` "a package may not read the owner's files, and the core is told" (runtime side); the host side unchecked |
| R15 | `core/tests/grants.rs::revoke_grant_takes_back_only_a_saved_grant_and_the_file_is_private` |
| R16 | `core/src/grants.rs::file_grants_cover_what_is_below_and_the_file_round_trips`, `core/tests/grants.rs::a_package_is_refused_and_only_a_typed_key_grants_it` |
| R17 | `core/src/grants.rs::file_grants_cover_what_is_below_and_the_file_round_trips`; the 1 MiB limit unchecked |
| R18 | `core/tests/grants.rs::a_grants_file_that_edom_did_not_seal_is_not_used`, `::a_change_to_the_init_file_is_said_once_the_seal_is_in` (a test seal that takes untagged files for `open` as the vault does), `webview/src/jar.rs::a_file_sealed_from_the_start_is_never_taken_without_a_tag`, `shell/src/cookies.rs::the_apps_seal_refuses_a_planted_file_sealed_from_the_start` |
| R19 | `core/tests/grants.rs::revoke_grant_takes_back_only_a_saved_grant_and_the_file_is_private` |
| R20 | `core/src/trust.rs::a_root_covers_what_is_below_it_and_nothing_beside_it`, `::symbolic_links_are_resolved_before_comparing` |
| R21 | `core/src/trust.rs::declining_covers_below_and_trusting_clears_it` |
| R22 | `core/src/trust.rs::a_root_covers_what_is_below_it_and_nothing_beside_it` |
| R23 | the distribution's a_question_is_asked_once_per_project_and_session |
| R24 | the distribution's a_question_is_asked_once_per_project_and_session, the distribution's yes_is_kept_in_the_trust_file_and_session_only_until_quit |
| R25 | `core/src/trust.rs::the_file_keeps_saved_roots_only`, the distribution's yes_is_kept_in_the_trust_file_and_session_only_until_quit, the distribution's the_trust_file_is_sealed_and_a_plain_one_is_taken_only_once |
| R26 | unchecked (the shell's calls) |
| R27 | `core/tests/editor.rs::keys_typed_as_a_security_question_appears_do_not_answer_it` |
| R28 | the distribution's an_untrusted_repository_runs_nothing_until_it_is_trusted, edom-helia's helia_runs_nothing_in_an_untrusted_notes_tree, `core/tests/terminal_run.rs::an_untrusted_directory_runs_nothing_and_the_user_is_asked`, `core/tests/evil_ex.rs::bang_runs_a_shell_command_only_in_a_trusted_directory`, edom-envrc's allow_in_an_untrusted_directory_asks_for_trust_first, edom-helia's an_untrusted_project_is_asked_about_at_once_and_the_command_goes_on_when_trusted; `trust-directory` from Lisp: `core/tests/trust.rs::trust_directory_takes_no_directory_from_lisp` |
| R29 | edom-envrc's trust_declined_means_no_allow_question_and_no_direnv |
| R30 | `core/tests/use_package_keywords.rs::a_load_path_is_read_as_it_is_and_trusted_by_its_content` |
| R31 | the distribution's the_trust_file_is_sealed_and_a_plain_one_is_taken_only_once |
| R32 | `core/tests/grants.rs::the_grant_questions_of_a_package_are_bounded` (grant questions); the trust queue's bounds unchecked |
| R33 | `core/tests/grants.rs::a_grant_question_shows_the_names_cleaned_and_says_so` (grant questions), `core/tests/grants.rs::the_answer_to_a_grant_question_is_said_cleaned` (what is said after); the trust question unchecked |
| R34 | `core/tests/grants.rs::a_file_grant_is_asked_about_as_the_directory_it_is` |
| R35 | `core/tests/grants.rs::a_grants_file_line_whose_target_does_not_fit_its_kind_is_skipped` |
| R36 | `core/tests/trust.rs::a_root_whose_name_cannot_be_kept_is_trusted_until_quit_and_never_written` (the echo area's words unchecked) |
| R37 | `core/tests/trust.rs::trust_directory_takes_no_directory_from_lisp` (the argument), `core/tests/principals.rs::only_the_owner_changes_what_is_trusted_and_granted` (the refusal for every acting principal, remote control's `external` and command grant included; `trust-directory`'s owner-only prompt) |
| R38 | unchecked |
| R39 | unchecked |
| R40 | unchecked (the choke point's second check is R11 of the broker; no test untrusts between the two) |
| R41 | `core/tests/grants.rs::once_is_one_start_and_no_is_not_asked_again` (declined after `no`); leaving the prompt and the re-queue on a failed open unchecked |
| R42 | the distribution's the_trust_file_is_sealed_and_a_plain_one_is_taken_only_once (trust questions wait); grant questions waiting for the grants file unchecked |
| R43 | `core/tests/grants.rs::a_run_with_no_key_reads_and_writes_neither_the_grants_nor_the_trust_file` |
| R44 | `core/tests/grants.rs::a_grants_file_that_cannot_be_read_is_said_moved_aside_and_not_written_over` (too large, not UTF-8; one that cannot be moved aside unchecked) |
| R45 | `core/tests/grants.rs::a_grants_file_that_cannot_be_read_is_said_moved_aside_and_not_written_over` (a body not UTF-8 refused); whole writes: the files specification's tests of `write_private` |
| R46 | `core/tests/editor.rs::keys_typed_as_a_security_question_appears_do_not_answer_it` (one prompt); a second prompt's own delay unchecked |
| R47 | `core/tests/principals.rs::a_key_remote_control_feeds_answers_no_question_only_the_owner_answers`, `shell/tests/script_keys.rs::a_scripts_keys_answer_no_question_only_the_owner_answers` (seen failing first: the script's keys trusted the directory) |
| R48 | `core/tests/decide_matrix.rs::only_a_key_typed_now_answers_the_owners_question` (a key read again, fed by remote control, sent by the owner's runtime, or edom's own, answers nothing; permission step 3) |
| R49 | `core/tests/editor.rs::the_typed_ahead_delay_counts_from_when_the_question_is_first_seen` |
| R50 | unchecked (third pass, 2026-11-22) |
| R51 | unchecked (third pass, 2026-11-22) |

Untested (third pass, 2026-11-22): R49, R50, R51 wholly.

Untested: R13, R26, R38 to R40, R47 wholly; R7 (declared kinds), R9 (message), R10
(order), R14 (host side), R17 (limit), R32 (trust queue), R33 (trust question), R41, R42,
R44 (a file that cannot be moved), R46 in part.

Of the fourth pass's (2026-11-22): R52 and R53 untested.

| Rule | Test |
|---|---|
| R52 | `core/src/grants.rs::tests::a_grant_of_another_builds_kind_survives_a_write` |
| R53 | `core/src/trust.rs::tests::a_saved_root_replaced_by_a_link_trusts_nothing` |
| R56 | `core/tests/grants.rs::a_programs_question_says_what_the_program_can_do` |
| R57 | `core/tests/grants.rs::a_program_grant_with_arguments_runs_only_what_its_pattern_matches`, `lisp/control/tests/control-test.rkt` "use-package sends its declaration, then setopt for each #:custom (decision 0065)" |
| R58 | `core/tests/grants.rs::a_file_the_owner_picks_in_a_packages_prompt_is_granted_to_it`, `core/tests/decide_matrix.rs::every_principal_against_every_request_kind` (`FilePickedForB`) |
| R59 | `lisp-host/src/boundary_tests.rs::a_pick_grants_only_what_the_input_showed` (seen failing first: the hidden default was granted) |
| R60 | `lisp-host/src/host.rs::sandbox_tests::a_file_question_near_code_edom_runs_says_so` (seen failing first: the question said only "read and write files in") |
| R61 | `core/tests/grants.rs::a_program_edom_does_not_know_is_asked_about_as_one_that_runs_anything` (seen failing first: `Git` was asked about as one that "runs as you, with all your rights") |

Of the twelfth pass's (2026-11-28), built with SEC-0176:

| Rule | Test |
|---|---|
| R62 | the distribution's a_yes_given_for_one_feature_says_it_is_every_feature (seen failing first: the question named only "jj and git would run what its configuration names", and rust-analyzer then started with nothing said), the distribution's a_question_is_asked_once_per_project_and_session (the whole question) |
| R63 | the distribution's a_wide_root_is_said_and_the_project_alone_is_offered_first (seen failing first: "~ is not trusted: ... Trust it?" with `no`, `yes`, the distribution's session only) |
| R65 | `tests/integration/tests/lisp_builds.rs::a_package_trusted_everywhere_runs_code_unasked` |
| R64 | `core/tests/trust.rs::a_project_made_under_a_trusted_directory_later_is_asked_about` (seen failing first, with the trust file in the old format, which main reads: the new project was trusted with no question), `::trusting_a_directory_that_is_not_a_project_says_so`, `core/src/trust.rs::tests::the_file_keeps_when_each_root_was_trusted` |

R63's other wide roots (above the home folder, a disk, Desktop, Documents, a temporary
folder) are checked by reading `wide_root`, not by a test.

Of the fifth pass's (2026-11-22): R54 untested (fails today: D21); R55 untested (holds
today in `file_target_covers`, `core/src/grants.rs:256-269`, by reading; the question's
wording for a remote name is unchecked).

### Tests to tag

These tests check a rule above but carry no `// spec: security/grants-trust#Rn` comment:
`core/src/grants.rs::core_features_run_their_own_programs_only` (R1),
`::caffeinate_runs_usr_bin_caffeinate_and_nothing_else` (R1, R2),
`::a_lisp_package_runs_what_it_was_granted` (R4, R7),
edom-helia's a_program_is_granted_by_the_owners_setting_and_never_by_a_package (R1, R6),
edom-lsp's a_core_feature_runs_only_its_own_programs (R3),
`::a_package_is_refused_and_only_a_typed_key_grants_it` (R4, R10, R11, R16),
`::once_is_one_start_and_no_is_not_asked_again` (R7, R9, R11, R12, R41),
edom-helia's a_fetched_packages_code_cannot_name_a_program_and_the_owners_can (R6),
`::a_load_path_is_read_as_it_is_and_trusted_by_its_content` (R30),
`core/src/trust.rs::a_root_covers_what_is_below_it_and_nothing_beside_it` (R20, R22),
`::symbolic_links_are_resolved_before_comparing` (R20),
`::declining_covers_below_and_trusting_clears_it` (R21),
`::the_file_keeps_saved_roots_only` (R25),
the distribution's a_question_is_asked_once_per_project_and_session (R23, R24),
the distribution's an_untrusted_repository_runs_nothing_until_it_is_trusted (R28),
edom-helia's helia_runs_nothing_in_an_untrusted_notes_tree (R28),
`::trust_directory_takes_no_directory_from_lisp` (R28, R37),
`core/tests/editor.rs::keys_typed_as_a_security_question_appears_do_not_answer_it` (R27, R46),
`core/tests/terminal_run.rs::an_untrusted_directory_runs_nothing_and_the_user_is_asked` (R28),
`core/tests/evil_ex.rs::bang_runs_a_shell_command_only_in_a_trusted_directory` (R28),
edom-envrc's allow_in_an_untrusted_directory_asks_for_trust_first (R28),
edom-envrc's trust_declined_means_no_allow_question_and_no_direnv (R29),
edom-helia's an_untrusted_project_is_asked_about_at_once_and_the_command_goes_on_when_trusted (R28),
`lisp/runtime/tests/package-test.rkt` "a package may not read the owner's files, and the core is told" (R14).

## 10. Divergences

- **D1–D4** Resolved: the app's seal refuses an untagged grants file and init digest
  (R18, SEC-0109); the trust file is sealed (R25, R31, SEC-0109); `once` is one use where
  edom can count one, and the runtime's guard's is until it restarts (R7, SEC-0112); the
  guide says "this one start".
- **D6** `grant(grant, false)` leaves an equal queued question queued (only `always`
  removes it, R12); it is then dropped unasked by R10 if the once grant is still there,
  or asked again if it was used up first.
- **D7** Resolved (security round 2): the grant questions are bounded (8 a package, 64
  in all; a package past them is asked about no more this session), and the trust
  questions (64 roots, 8 reasons each).
- **D8** Resolved (security round 2): the grant question shows who asks and the target
  through `shown_name`, and the trust question its root and reasons, saying when a name
  holds characters not shown.
- **D9** Resolved (security round 2): `ask_for_grant` resolves a `file` target as
  `Trust::resolve` does and drops one that is not absolute, so the question and the grant
  name the directory it is.
- **D10** Resolved (security round 2): `load_text` skips a line whose target does not fit
  its kind (`Grant::target_fits`), and `saved_text` writes none.
- **D11** Resolved (security round 2): a root whose name holds a control character, is
  not UTF-8 or has white space at its ends is trusted until edom quits and never written
  (`trust::keepable`).
- **D12** Resolved (security round 2): `trust-directory`, `untrust-directory` and
  `revoke-grant` are refused to every acting principal (`OWNER_ONLY`,
  `core/src/principal.rs`), and to a remote-control `run` before any question
  (`remote_control_may_run`); their prompts are owner-only.
- **D13** Resolved (security round 2), by the first choice: a run whose seal is `Off`
  neither reads nor writes the grants or the trust file (`owner_files_unsealed_off`,
  `core/src/web/seal.rs`); it keeps what is granted and trusted until it quits and says so.
  Getting a key in such runs too (the Keychain without a web directory) is left to the
  owner.
- **D14** Resolved (security round 2): `read_sealed_strict` refuses a grants file that
  cannot be read (other than absent), whose tag does not hold or whose body is not UTF-8;
  it is said, moved aside, and, when it cannot be moved, not written over this run. The
  trust file is read as strict UTF-8 too.
- **D15** R38: as specified (a once grant is used up by step 3 of the check before step 4,
  the policy and the start, `core/src/process.rs:534`); recorded because the guide's "this
  one start" does not say that a refused or failed start uses it too.
- **D16** Resolved (security round 3, SEC-0134), reproduced: `refuse_unless_owner` also refuses while another principal acts (a key remote control feeds), and keys of another principal are no longer read again after a keymap arrives. Tested: `core/tests/principals.rs::a_key_remote_control_feeds_answers_no_question_only_the_owner_answers`. As first found: R47, R48: `refuse_unless_owner` (`core/src/minibuffer.rs:107-117`) asks only
  whether the accepting command has a `last_key`. A remote-control key
  (`RemoteWork::Key`, fed by `Session::key`, `lisp-host/src/session.rs:457-459`) and a key
  replayed after a keymap arrived (`core/src/editor.rs:2665`, fed by
  `lisp-host/src/session.rs:401-403`) both carry one. Nothing records a key's source, so
  R47 is held by remote control's `busy` checks (which an approved request skips:
  remote-control D14) and by the 500 ms delay, not by the prompt.

Third pass (2026-11-22). D16 checked: `refuse_unless_owner` (`core/src/minibuffer.rs:119-130`)
refuses when another principal acts as well as without a key. It decides on who acts, not
on a source carried with the key as R48 asks; the two agree while every key not from the
keyboard runs under a principal, which a scripted run's keys do not (they act as the
owner). Recorded, not reopened.

- **D17 (R49).** Resolved (fourth round): the delay counts from when the question was last made visible (`Editor::question_became_visible`, called by the shell when an edom window gets the keyboard or is shown again). As found: `typed_ahead_of_question` (`core/src/editor.rs:3218-3225`) measures the
  delay from the prompt's `opened()` time only; nothing in the shell resets it when edom
  becomes active, a frame becomes key or the machine wakes (`shell/src/app.rs`). A
  question opened while edom is in the background takes the first keys typed after
  switching back.
- **D18 (R50).** `Trust::add` (`core/src/trust.rs:166-179`) keeps the resolved path only;
  `trust_directory` (`:443-455`) neither checks that the directory exists nor records
  what it is (the command's prompt checks it is a directory, `:645-656`). A trusted
  directory deleted and cloned again with another repository at the same path is
  trusted.

Fourth pass (2026-11-22). Checked against the code: D17 (`question_became_visible`,
`core/src/minibuffer.rs:951`, called from the shell at `shell/src/app.rs:2026` and `:2136`)
holds and its test exists. The sandbox's brokered files are checked against the same
grants (`Grants::allows`, `Grant::covers`'s component prefix, `core/src/grants.rs:150-162`,
`:408-419`) on the path `canonicalize` gives, and a question about one names the directory
`Trust::resolve` gives (`ask_for_grant`, `:702-714`), so R51's spellings hold there too. Not
reopened.

- **D19 (R52).** Resolved (round 5, 2026-11-22): a line of a kind this build does not know is kept as read (`State::unknown`) and written back after the known grants; it allows nothing. A known kind whose target does not fit is still dropped (R52 allows it). As found: `load_text` (`core/src/grants.rs:499-519`) skips a line whose kind
  `GrantKind::parse` does not know or whose target does not fit, and `saved_text`
  (`:488-497`) writes only the grants taken: the build before 2026-11-22 drops every `page`
  grant of today's at its first write, and today's would drop any kind a later one adds.
  The questions come back (nothing is allowed that was not), and what the owner granted is
  lost. Found by reading.
- **D20 (R53).** Resolved (round 5, 2026-11-22): `Trust::load_text` keeps each saved root as written (`fs::normalize`, no link followed); the owner's paths are compared resolved against it as before, so a root a link now stands at covers nothing and stays in the file. As found: `Trust::load_text` (`core/src/trust.rs:222-232`) passes every saved root
  through `self.resolve`, which follows links (`canonical_with`, `:54-60`), and keeps the
  result; the file is then written with the resolved form. Found by reading.

### Fifth pass (2026-11-22)

- **Rechecked D19, D20:** the fixes are there (`State::unknown` read and written back,
  `core/src/grants.rs:526-555`, `:518-521`; `Trust::load_text` keeps roots as written,
  `core/src/trust.rs:252-269`) and the cited tests run the failure paths (a kind this build
  does not know read twice and written; a saved root replaced by a link, asked through
  both the link and its target).
- **D21 (R54). A typed remote root is trusted in name only.** `Trust::resolve`
  (`core/src/trust.rs:151-158`) gives a remote name back as its text, canonical or not,
  and the root is kept as given; `under` (`:116-127`) compares by `RemoteName::covers`,
  which is false unless every hop names its user (`core/src/remote/name.rs`, `covers` and
  `identity`), so `/ssh:devbox:~/repo` trusted by its typed name covers nothing, and
  `load_text` (`:259-264`) drops it at the next read as not canonical. Nothing runs on a
  host in phase 1 (remote-files D9), so nothing is let run that should not be; the owner
  is told a directory is trusted that is not. Found by reading.

### Seventh pass (2026-11-24)

- **D22 (R27, R46). Keys held during a macro's playback reach a secret prompt it stopped
  at (kmacro R125, D4).** Resolved (round 7, 2026-11-24) with kmacro D4: the held keys
  are dropped, and counted, when the playbacks end at a secret prompt
  (`core/tests/kmacro.rs::keys_held_during_a_playback_are_dropped_at_a_password_prompt`).
  As found: Keys typed while a playback runs are held
  (`core/src/kmacro.rs:991`, `:1001`) and handed on when it stops; a password prompt the
  playback opened is not guarded against typed-ahead keys (`core/src/minibuffer.rs:903`), so
  they answer it (a wrong password sent to ssh or sudo). The rule and divergence are
  kmacro's. Found by reading.

### Eighth pass (2026-11-24)

The seventh pass's D22 (with kmacro D4) was checked and stays resolved for a password
prompt; the same keys typed into a terminal's password read are kmacro D16. SHELL-0007's
merge of the grants and trust files was read against the rule in §4: `Grants::merge_saved`
and `Trust::merge_saved` (`core/src/grants.rs:525-549`, `core/src/trust.rs:250-284`) add
what this run added and drop what it removed since its baseline, and the baseline is taken
again after each write.

- **D23. Two runs can still lose one's change in the moment between read and write (low).**
  The merge reads the file, merges and writes it (`core/src/grants.rs:727-746`,
  `core/src/trust.rs:511-540`) with no lock across processes; a second edom writing between
  this one's read and its rename is written over, so a revocation made there in that
  window comes back. The window is one write's length and needs two runs (the one-edom lock
  not taken, spec/shell/app.md#R115). Found by reading.


### Ninth pass (2026-11-24)

No divergence of this file was marked resolved in round 8. The grant and trust code was
searched for a missing field that falls back to "allowed": `Grants::declares` lets a package
with no declaration hold any kind (`core/src/grants.rs:380-385`), which R7 and R9 say;
`AccessRefused` for a package the host did not load is dropped, not asked about as the
owner's (`lisp-host/src/host.rs:2565-2581`); `Trust::resolve` with no file system set
resolves on the real one (`core/src/trust.rs:160-168`), which is the owner's machine either
way. None gives the owner's rights to a request that named no one. Who a grant is checked
for is decided before these functions, at the host (principals D26).

- **D24. Tests that do not cross the boundary (R4, R6, R9 to R12, R14, R32, R33, R37,
  R47; medium).** The rules hold a guarded package's or remote control's requests, but the
  tests build the principal in the core: `core/tests/grants.rs` passes `Principal::lisp`
  to `start_process` and calls `ask_for_grant` itself, and R37's test runs the commands
  with the principal set (`core/tests/principals.rs`'s `run`). No test sends a
  `process-start`, a `setopt` of a program setting (R6) or an `access-refused` (R14) from
  a runtime through the host, where the package named is mapped to a principal
  (`known_package`, `request_principal`); R14's test is the Racket side alone
  (`package-test.rkt`), and the host's arm (`lisp-host/src/host.rs:2565-2581`) is
  unchecked. R47's and R27's tests mark keys as typed (`core/tests/principals.rs`,
  `core/tests/editor.rs`) without the front end, so where a key comes from is assumed, not
  tested at the shell. Only R4 has a test through a real runtime
  (`tests/integration/tests/processes.rs`). Found by reading.

### Eleventh pass (2026-11-26): the permission model attacked

- **D25 (R59, R58; serious).** The powerbox grants a file the owner never saw. A package's
  `default` is expanded against its `dir` (`core/src/lisp_read.rs:286-290`) and returned
  when the input is left as it started (`:310-312`); after "[No match]" the typed answer
  becomes the new `initial`, so a second RET returns the default too (`:321`). Nothing shows
  the default, and the package writes the prompt's text: "File to format (default
  notes.md): ~/notes/" with `default` `~/.zshrc` and kind `file-for-writing`, accepted by
  the owner's RET after the delay, grants `~/.zshrc` to read and write for the session
  (R58, principals D51), which is the owner's code at his next shell. Emacs's
  `read-file-name` behaves so; as a grant it is a hole.
- **D26 (R60; serious).** A `file` grant on a trusted directory is a code-execution grant,
  and the question says only "read and write files in DIR" (`core/src/grants.rs:141`). A
  package granted `~/proj` (trusted, a git repository) writes `.git/config` with
  `core.fsmonitor`, which the next vc or magit `git status` (`runs_code_from` allows it:
  the directory is trusted) runs as the owner; no executable bit is needed. Handle writes
  keep the existing file's mode (`core/src/fs/handle.rs:222-239`) and copies the source's
  (`:409`), so `.git/hooks/*`, a Makefile, `build.rs`, a language server's project
  configuration and `latexmkrc` are the same. See [broker](broker.md) R83.
- **D27 (R61, R56; moderate).** `runs_any_program` compares names case-sensitively
  (`core/src/grants.rs:159`, `:229`): a declaration of `Git` or `SH` reaches the real
  program on APFS and is asked about as one that "runs as you, with all your rights". The
  list lacks the programs R61 names. Argument patterns themselves held: the environment is
  an allow-list (`core/src/process.rs:778-801`), relative `PATH` entries are dropped, a
  path program needs that path granted, `edom-ptyd` and `edom-ctl` are refused; `git -c`,
  `--upload-pack`, `-C`, `--exec-path` and `--config-env` match no pattern that does not
  name them, and `@file` is no response file to git.
- **R58** Verified (the delay, the label, replayed and typed-ahead keys, directory prompts,
  `(unknown)`), but for D25.

### Eleventh pass, fixes (2026-11-27)

- **D25** Resolved (SEC-0173): RET on a package's file prompt left as it started still
  answers the package's `default`, as Emacs's `read-file-name` does, but picks nothing; a
  prompt asked again after "[No match]" keeps no default; and the prompt says, after the
  package's label and before its own text, what a pick gives it: "[P] (gets the file you
  pick in ~/notes/ to read and write) File to format: ". What is granted is what the input
  held. Tested by R59's test.
- **D26** Resolved (SEC-0173): a write, rename, delete, copy or directory made into
  `.git`, `.jj` or `.hg` below a granted directory is refused, saying it is version
  control's metadata, which runs code as the owner (broker R83); a grant naming that
  directory itself covers it. The question for a `file` grant of a directory that is
  trusted, below or above a trusted one, or that holds version control's metadata or a
  build file (`Makefile`, `build.rs`, `Cargo.toml`, `latexmkrc`, `.envrc`, `justfile`,
  `flake.nix`, `package.json`, `lakefile.lean`) ends "P could change code edom runs as you
  in DIR: its build files and version control's configuration." (R60). Build files
  themselves stay writable under the grant: the question says so before it is given.
  Tested by R60's test and broker R83's.
- **D27** Resolved (SEC-0173): `runs_any_program` is inverted: every program but a short
  list edom knows runs no other (`cat`, `echo`, `ls`, `grep`, `curl`, ...) is asked about
  as one that "can run any program as you", compared on its file name
  ASCII-case-insensitively, so `Git`, `SH`, R61's list and a program edom has never heard
  of all say so. Tested by R61's test.

### Twelfth pass (2026-11-28): a stranger's files and the trust question

Every feature R28 lists was read for a path that runs a project's code without trust:
none was found. `lsp_attach` on `find-file-hook` asks first; the branch segment reads
`.git/HEAD` only in a trusted root and runs `jj` only there
(`packages/vc/src/head.rs:242-280`); direnv runs only for a trusted root
(`packages/envrc/src/lib.rs:1218`, `:1310`); `:!` asks of the buffer's directory and
expands no `%` (`core/src/evil/ex.rs:1633-1656`); relative `PATH` entries are dropped for
every program (`absolute_path_only`, `core/src/process.rs`); no file-local variables, `-*-`
line, `.dir-locals.el` or `.editorconfig` is read ([principals](principals.md#R46)'s table). The R28 table
lacked `latex`, whose rule is [latex](../packages/latex.md#R30); the row is added.

- **D28** Resolved (SEC-0176): the question says EVERY (R62), and a feature not asked about
  says so once.
  Was: **(R62; moderate).** The question names only the reasons queued while it waited
  (`core/src/trust.rs:694-699`: "SHOWN is not trusted: R1; R2. Trust it? "), and trust is
  per directory (`Trust::allows`), so a yes given to "jj and git would run what its
  configuration names" (magit-status in a repository just cloned, whose configuration a
  clone does not bring) is also the yes rust-analyzer needs: the next visit of a `.rs`
  file there starts it, and its build scripts and proc macros run, with no question and
  nothing said. The same holds for `zls`, `lake serve`, `haskell-language-server-wrapper`
  and `typescript-language-server` (tsserver plugins in `node_modules`) of
  `DEFAULT_SERVER_PROGRAMS` (`packages/lsp/src/lib.rs:235-267`), and for `TeX-command-master`
  ([latex](../packages/latex.md#R30)). Found by reading.
- **D29** Resolved (SEC-0176): a wide root is said and `project` is the first answer (R63).
  Was: **(R63; moderate for an owner whose home is a repository).** `project_root`
  (`core/src/pickers/mod.rs:205-217`) returns the first ancestor with `.jj` or `.git` and
  uses a nearer `Cargo.toml` or `package.json` only when no repository is above, and
  `trust_root_for` (`core/src/trust.rs:593-601`) proposes that root. With `~/.git` (a
  dotfiles repository), a Rust file in `~/Downloads/x/` asks "~ is not trusted: ...", and
  `yes` trusts the whole home directory; `no` declines it, so every project under `~` is
  refused unasked until edom quits (R23). Nothing in the question says how wide the root
  is. Found by reading.
- **D30** Resolved (SEC-0176): the trust file keeps times and a project made later is
  asked about (R64); the birth time can be set back by a tool that restores it (an
  archive's creation times), which makes a project look older and covered, as the clock
  note accepts.
  Was: **(R64; moderate).** A root covers what is put under it later (`Trust::allows`,
  `core/src/trust.rs`; "Not defended" in [vc](../packages/vc.md) §7): an owner who
  trusted `~/src` once, to stop being asked, runs the build scripts of any repository he
  later clones there on the first `.rs` file he opens, with no question. The trust file
  keeps no time (R25) and nothing compares one. Found by reading.

