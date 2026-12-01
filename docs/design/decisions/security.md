# Decisions: security

Same format as `../decisions.md`. The findings (F-01 to F-34) and plan (P-01 to P-24) these
cite are from a private review of the owner's machine; [the threat model](../../threat-model.md)
is the public summary. The owner's rule for this part: **code from a directory must
not run unless the owner has given that directory trust.** SEC-0001 to SEC-0049 are this
workstream's; SEC-0050 on are another's.

## SEC-0001 Workspace trust: per directory, by the owner, never seeded

- **Date:** 2026-11-16
- **Context:** Opening a file in a cloned or unpacked repository started rust-analyzer, which
  builds the repository's build scripts and proc macros (F-03). P-08 asked for a trusted list
  for language servers; the owner generalised it to everything that runs code a directory
  controls.
- **Decision:**
  - One list of trusted directories in the core (`core/src/trust.rs`, `Trust`), shared by
    every copy of the process choke point, so worker threads see it. A trusted directory
    covers everything below it. Paths are compared after links are resolved, on the
    editor's file system (a link into a trusted tree is trusted, one out of it is not; a path
    that does not exist yet is resolved as far as it exists).
  - A command that runs code from a directory says so (`ProcessCommand::runs_code_from`), and
    `ProcessAccess::check` refuses it (`Denied`, "... is not trusted") before the policy is
    asked. This is the backstop: a feature that forgets to ask still runs nothing.
  - Each feature also asks on the editor's thread first (`Editor::trusted_or_ask`): the
    question is queued and asked in the minibuffer between commands or after background
    work, never while another prompt is open or a key sequence is half typed, and nothing
    waits for it. "~/src/foo is not trusted: rust-analyzer would run its build scripts and
    proc macros. Trust it?" with `no` (first, so `RET` declines), `yes` (kept) and `session`
    (until edom quits). Questions about one directory from several features are one
    question with all their reasons. The directory proposed is the project (`project_of`) of
    the one that needs trust, so one answer covers a Cargo workspace or a notes tree.
  - Asked once per directory and session: the directory counts as declined as soon as the
    question is shown, so `no` and `C-g` are the same and nothing nags. Trusting later (the
    command, or a question from another directory above it) clears that.
  - Kept in `~/Library/Application Support/edom/trust`, one absolute path per line with a
    comment header, written 0600 through the file choke point (`write_private`); the shell
    makes the directory 0700. `--trust-file PATH` puts it elsewhere; a measured, scripted or
    timed run without the flag keeps trust in memory only, so tests never read or change
    the owner's list. The file is never seeded: nothing is trusted until the owner says so
    (P-08 had proposed `~/edom`, `~/helianthus` and the Agda trees; the owner said no).
  - Commands: `trust-directory` (asks, starting at the current project; takes no argument,
    so a Lisp command can only put the question, not answer it), `untrust-directory`
    (chooses from the trusted ones; programs already running there keep running),
    `list-trusted-directories` (the buffer `*trusted directories*`). No keys: the owner
    mirrors keys in Emacs, which has none for these.
  - Trusting starts what waited: buffers without a server attach again, version control
    views of the directory are read again, direnv is asked on the next command.
- **Alternatives:** Per-feature lists (the owner wanted one rule); asking with a blocking
  dialog (input never blocks); trusting a file's directory rather than its project (one
  question per crate of a workspace); a list keyed by repository identity (a moved checkout
  is a different directory, which is the conservative reading).
- **Not covered:** a Lisp package can still edit the minibuffer and accept the question
  through `ops` and `run-command` (the runtime runs with the owner's rights, F-04); P-16 and
  a Lisp capability system close that.

## SEC-0002 Language servers start nothing in an untrusted directory

- **Date:** 2026-11-16
- **Context:** P-08 offered two ways for a root the owner declines: start nothing, or start
  rust-analyzer with `cargo.buildScripts.enable` and `procMacro.enable` off through
  `workspace/configuration`.
- **Decision:** Start nothing. Before the first server of a root starts, `lsp_attach` asks
  (reasons: "rust-analyzer would run its build scripts and proc macros", "lake would run its
  lakefile", "the Typst language server (tinymist) would start there"); declined, the buffer
  is marked unserved and costs nothing after each command. Every configured server is gated,
  not only the two that run project code: tinymist runs Typst packages' WebAssembly plugins
  and nil can evaluate flakes, and one rule is easier to trust than a list of exceptions.
- **Alternatives:** rust-analyzer with build scripts and proc macros off (it still runs
  `cargo metadata`, which reads `.cargo/config.toml` from the tree, where `build.rustc-wrapper`
  and friends name programs; and lake has no such switch); asking only for rust-analyzer and
  lake (an exception list that grows with every server).

## SEC-0003 direnv needs edom's trust as well as its own allow

- **Date:** 2026-11-16
- **Context:** An `.envrc` is a shell script. direnv runs it only if `direnv allow` was run
  (F-24), but an allow entry can outlive the owner's memory of why, and a repository unpacked
  over an allowed path keeps the entry for an unchanged file.
- **Decision:** `ProjectEnvs::env_for` returns nothing for an `.envrc` in a directory that is
  not trusted, and `direnv export json` carries `runs_code_from`. The mode line says
  `envrc?` (`ProjectEnvStatus::Untrusted`). After each command, an untrusted `.envrc` above
  the buffer's directory asks once ("direnv would load its .envrc"). The buffer asked about is
  the one below a prompt (`main_buffer`), not the minibuffer, whose directory is only edom's
  working directory. Children started in an untrusted directory get no project environment,
  so a devShell's `PATH` from there never reaches them.
- **Alternatives:** Leaving direnv's allow as the only gate (two lists the owner must keep in
  step, but either refusing is enough to run nothing, which is the point).

## SEC-0012 envrc-allow: direnv's allow from inside edom, by the owner's key only

- **Date:** 2026-11-17
- **Context:** The owner's Emacs has `envrc-global-mode` and with it envrc.el's commands
  (`envrc-allow`, `envrc-deny`, `envrc-reload`, `envrc-reload-all`, `envrc-show-log`).
  edom had the environment (PROC-0005, SEC-0003) but never ran `direnv allow`: a blocked
  `.envrc` had to be allowed in a shell outside edom, and was asked about again every 5 s
  until then. Allowing an `.envrc` lets a shell script run with the owner's rights each
  time it is loaded, so it is a decision Lisp, a page or a project must not be able to make.
- **Decision (`packages/envrc/src/lib.rs`):**
  - **`envrc-allow`** (effect `external`) finds the nearest `.envrc` at or above the
    buffer's directory. In a directory edom does not trust it puts the trust question first
    (SEC-0001's, "direnv would load its .envrc"); once trusted, the allow question follows;
    if trust is declined, nothing more is asked and a second `envrc-allow` fails with the
    `trust-directory` hint. The allow question is owner-only (SEC-0059, SEC-0069: only a
    typed key accepts it, Lisp cannot edit the minibuffer meanwhile): "Allow
    ~/src/p/.envrc? It runs as a shell script with your rights", `no` first. `yes` checks
    trust again, then runs `direnv allow <dir>` through the choke point as
    `Core("direnv")`, marked `runs_code_from(<dir>)` so the choke point refuses it in an
    untrusted directory even if a bug got that far, then `direnv export json`.
  - **`envrc-deny`** runs `direnv deny <dir>` and drops the environment at once: programs
    started there afterwards get none (running ones keep theirs). It needs no question and
    no trust, since it only takes rights away.
  - **Blocked is its own state** (`ProjectEnvStatus::Blocked { denied }`). The echo area
    says "direnv: ~/src/p/.envrc is blocked (M-x envrc-allow)" once per directory; it is
    asked about again only when the `.envrc` changes, or on `envrc-reload`, not every 5 s
    (an `.envrc` that fails with an error still is). Allowing it in a shell outside edom
    therefore needs an `envrc-reload` here.
  - **Runs are numbered**: a run of direnv overtaken by a deny or a reload is dropped
    when it finishes, so a slow `export json` cannot bring back an environment just denied.
  - **`envrc-reload`** and **`envrc-reload-all`** compute again now, whatever the watched
    files say, in trusted directories only. After a run that changed an environment, the
    language servers running at or below it are named: "environment changed: restart
    rust-analyzer? (lsp-restart)". They are not restarted (envrc.el does not either);
    terminals started afterwards get the new environment, running ones keep theirs.
  - **`*envrc*`** (`envrc-show-log`) lists the last 50 runs, newest last: directory, what
    ran, what it came to, and direnv's stderr without colours (the last 200 lines). direnv
    names variables there (`export +VAR ~PATH`) and gives no values; stdout, which holds
    the values, is never kept. What an `.envrc` itself writes to stderr is kept, as in
    envrc.el's log.
  - **Mode line**, as envrc.el's lighter: `envrc` in the theme's new `success` colour,
    `envrc[error]` and `envrc[blocked]` in its `error` colour, `envrc…` while loading,
    `envrc?` when not trusted, nothing where there is no `.envrc` (envrc.el's
    `envrc[none]`). A click on `envrc[error]` shows `*envrc*`; on any other state it says
    the state (`envrc-status`, which names `envrc-allow` for a blocked one).
  - **Keys:** envrc.el's `envrc-command-map` is for a prefix the user binds, and the
    owner binds none. edom binds nothing global; the commands are under the free leader
    prefix `SPC p e` (`a` allow, `d` deny, `r` reload, `R` reload all, `l` log), labelled
    `envrc`.
- **Alternatives:** Running `direnv allow` on a plain Lisp-callable command (a package
  could allow any `.envrc`); allowing without edom's trust (two lists, but edom's trust
  is the one this workstream promises); restarting language servers after a reload
  (envrc.el does not, and a restart loses the server's state).
- **Tested:** `packages/envrc/tests/envrc.rs` (a scripted direnv in temporary directories: the
  question, Lisp refused, the path given to `direnv allow`, trust first, trust declined,
  deny, reload, reload-all, the log's text, the blocked message once and no retry until
  the file changes, the server named after a changed reload),
  `engine/src/view/tests/mode_line.rs` (the part's states and colours).

## SEC-0004 jj and git run nothing in an untrusted repository

- **Date:** 2026-11-16
- **Context:** A repository that came as an archive brings `.git/config`, and git runs
  programs that configuration names when edom reads the status (F-28). The owner allowed
  either running nothing or running with overrides that disable every such setting.
- **Decision:** Run nothing. Every version control job (`vc_job`) checks trust first and
  fails at once with "~/x is not trusted, so version control does not run there", and asks
  once; every `jj` and `git` command carries `runs_code_from(repo)`. Trusting reads the
  repository's views again.
- **Why not overrides.** The git settings that run a program, read for this decision:
  `core.fsmonitor`; `core.hooksPath` and `.git/hooks/*` (commit, merge, checkout, rebase,
  push); `core.pager` and `pager.<cmd>`; `core.editor`, `sequence.editor`; `core.sshCommand`,
  `ssh.variant`; `core.askPass`; `core.gitProxy`; `credential.helper` (a list: needs an empty
  entry to reset); `diff.external`; `diff.<driver>.command` and `diff.<driver>.textconv`;
  `filter.<driver>.clean`, `.smudge` and `.process` (run by `status` and `diff` on files whose
  stat changed); `merge.<driver>.driver`; `gpg.program`, `gpg.<format>.program`,
  `gpg.ssh.defaultKeyCommand` (with `commit.gpgSign`, `tag.gpgSign`, `log.showSignature`);
  `remote.<name>.uploadpack` and `.receivepack` (run locally for local remotes);
  `protocol.<name>.allow` with `ext::` URLs and `url.<base>.insteadOf` rewriting to them;
  `core.alternateRefsCommand`; `submodule.<name>.update = !cmd`; `trailer.<token>.cmd`;
  `difftool.<tool>.cmd`, `mergetool.<tool>.cmd`; `alias.*` (only when invoked by name);
  `gc.auto` and `maintenance.*` (start more git with the same configuration). The driver
  settings are keyed by names the repository chooses (and selects through its own
  `.gitattributes` and `.git/info/attributes`, the latter ranked above anything edom could
  set), so a fixed list of `-c` overrides cannot cover them; covering them means reading the
  configuration first and trusting that git treats every empty value as "none". Running
  nothing is the one answer that is right without that.
- **jj:** since 0.3x jj keeps repository and workspace configuration outside the tree
  (`jj help -k config`, 0.46), so jj's own settings (`fsmonitor.backend`, `signing.*`,
  `ui.pager`, `ui.diff-formatter`, `merge-tools.*`, `fix.tools`) come from the owner. But jj
  runs git for fetch and push, which reads the backing repository's `.git/config`, and older
  jj read `.jj/repo/config.toml` from the tree. One rule for both.
- **Also:** every child's `PATH` loses its relative entries (`.`, `bin`, an empty one), which
  name directories relative to where the program runs; git or rg started in a repository
  would otherwise run that repository's copy (`absolute_path_only`, `core/src/process.rs`).
- **Alternatives:** `git -c core.fsmonitor=false -c core.hooksPath=/dev/null ...` for status
  only (misses filters and textconv); `GIT_CONFIG_COUNT` overrides (the same gap, though
  they would reach the git that jj starts).

## SEC-0005 Agda and helia

- **Date:** 2026-11-16
- **Context:** Checking an Agda file runs its macros and tactics (and, with `--allow-exec`,
  the programs `~/.agda/executables` lists). helia's build runs the code blocks of entries
  (helia-extern, sandboxed by helia but still the project's code), `sync.sh` is the
  project's own script, and the sync client and the daemon client send JSON to sockets the
  tree names (F-19).
- **Decision:** `agda_send` refuses a file whose directory is not trusted ("Agda would check
  its files, which runs their macros") and asks; the Agda process carries `runs_code_from`.
  helia: `helia_cli` (every CLI call), `helia_run` (`serve`, `build`, `sync.sh`) and
  `helia_call` (a daemon request goes the CLI way, which refuses) need trust of the helia
  root, and sync mode turns on only in a trusted tree. The input method's `agda` (reading
  the table of the installed Agda) runs no project code and is not gated.
- **Alternatives:** `--no-allow-exec` for Agda (a file's OPTIONS pragma comes after the
  command line, and macros are code anyway).

## SEC-0006 `ops` batches are held to their invoke's effect class (P-18)

- **Date:** 2026-11-16
- **Context:** F-04: effect classes were enforced for `run-command` and `create-buffer` only,
  so a command declared `pure` could edit, and on a live page fill a field or press a button
  through `set-attr`.
- **Decision:** `Editor::apply_batch_as((command, effect), ...)` checks every operation
  before applying any: `set-point` and `set-position` need `local`; every other text and tree
  operation `reversible`; a `set-attr` of `value` or `edom-do` on an element of a live web
  page `external`. A refusal is `effect-denied` for the whole batch, naming the command and
  the first operation: "peek is declared pure and may not edit, which is reversible". The
  Lisp host applies every batch of a running invoke this way; a batch outside any invoke
  (an init file, a hook handler, an invoke that has ended) is held to nothing, as
  `process-start` is (`docs/reference/protocol.md` §8). No built-in Lisp command under `lisp/`
  declared less than it does: `upcase-word` and `zap-element` are `reversible`, the heading
  commands `external` (they run `web-focus`), `page-outline` `local` (it only makes a
  buffer), the elisp-lite commands `reversible` by default.
- **Open:** `remove-node` of an element of a live web page asks the page to remove it; it is
  held as `reversible` although undo does not put it back there (`zap-element` on a web
  page). It acts on the page's own document only, not on the site.
- **Alternatives:** Checking in the host (the core knows which nodes are live page
  elements); refusing only the offending operation (a batch is atomic).

## SEC-0007 Less on disk: secrets keep no undo history, page URLs lose their query (P-10)

- **Date:** 2026-11-16
- **Context:** F-07, F-08. Undo histories and the session file were already 0600.
- **Decision:**
  - No undo history is written or read for a file that is a secret by name (`.env*`, which
    includes `.envrc`; `.netrc`, `.pgpass`, `.git-credentials`, `.npmrc`, `.pypirc`,
    `id_rsa*`, `id_dsa*`, `id_ecdsa*`, `id_ed25519*`), by extension (`pem`, `key`, `p12`,
    `pfx`, `jks`, `keystore`, `kdbx`, `gpg`, `age`, `asc`) or by place under the home
    directory (`.ssh`, `.gnupg`, `.password-store`, `.config/dcli`, `.aws`, `.kube`,
    `.docker`, `.config/gh`), as visited or with links resolved. A history written before
    is removed at the next save.
  - `undo-history-purge`: asks for a file (starting at the current buffer's) and removes its
    saved history; `all` removes every `*.sexp` in the history directory, after a yes.
  - The session keeps a page's URL, and a name that is still its URL, without query and
    fragment, and leaves out pages of the `banking` and `private` profiles altogether. A
    page that needed its query comes back without it.
- **Alternatives:** A setting to keep full URLs (P-10's "unless the owner keeps them"; not
  asked for); encrypting the histories (the key would sit next to them for the same user).

## SEC-0008 The editor server is bounded (P-12)

- **Date:** 2026-11-16
- **Decision:** A request longer than 64 KiB is refused without reading more
  (`EDIT_REQUEST_LIMIT`); at most eight clients are connected at once and the ninth is
  answered "refused" at once (`EDIT_CLIENT_LIMIT`); a client that sends nothing for ten
  seconds is dropped; client threads have small stacks. The echo area names the file a
  program asked for: "Editing ~/x/PROMPT.md for a program: C-c C-c or Z Z when done, ...".
- **Alternatives:** A peer credential check (`getpeereid` gives the same user for every
  process of the owner, which is the case F-18 is about).

## SEC-0009 `find_root` no longer looks above the current directory (P-13)

- **Date:** 2026-11-16
- **Decision:** `$EDOM_ROOT`, else the nearest `lisp/runtime` above the executable. Tests run
  binaries from `target/` inside the checkout, or in the dev shell, which sets `EDOM_ROOT`,
  so no test needs the fallback, and it is gone everywhere rather than kept for tests. The
  bench's own `find_root` (`bench/src/machine.rs`) still looks above the current directory:
  it is a development tool run from the checkout.

## SEC-0010 What is not gated, and why

- **Date:** 2026-11-16
- **Decision:** These run without asking about trust:
  - Terminals: the owner starts them and types what runs. They get a project environment
    only from a trusted `.envrc`.
  - The pickers' `rg`: it reads `.gitignore` and `.ignore` but runs nothing they name, and
    its own configuration file comes only from `RIPGREP_CONFIG_PATH`.
  - Tree-sitter: the grammars are compiled into edom.
  - The Lisp runtime and its init files: they come from the checkout and the owner's
    Application Support directory, not from the directory being edited (F-27; P-19 and a
    review step for `lisp/` are the plan there). No per-directory Lisp, dir-locals, modeline
    evaluation or project file is evaluated anywhere in edom: searched in `core`, `lisp`,
    `shell` and `engine`.
  - Lisp's `process-start`: held to the `external` class of its command; which programs Lisp
    may run is P-16 (since SEC-0069: only what the owner granted).
  - Web pages, `file:` ones included: their scripts run in WebKit's sandboxed content
    process. The built-in renderer runs no scripts.
  - Files opened through the editor server: opening runs nothing; a language server for
    them asks as any other buffer does.
  - The input method's `agda` (SEC-0005).

## SEC-0011 The independent audit's items for this work (A-01 to A-03, A-06, A-07, A-11, A-12, A-22, A-24)

- **Date:** 2026-11-16
- **Context:** An audit of the same day (A-xx) listed what the trust gate and P-18 must cover.
- **Decision:**
  - A-01: the gate is inside `lsp_attach`, which every way of making a buffer current goes
    through (keys, `open_file`, session restore, the editor server, `workspace/applyEdit`
    visiting a file). Picker previews visit without attaching, as before.
  - A-02, A-03: every `jj` and `git` job, view refreshes included, goes through `vc_job` and
    runs nothing in an untrusted repository (SEC-0004). In trusted ones, diffs and `show`
    also pass `--no-textconv` beside `--no-ext-diff`. Hooks and fsmonitor of a trusted
    repository stay on: they are the owner's.
  - A-06: sync mode turns on only in a trusted tree, without asking (a preview visits files
    too), and the daemon client sends nothing for an untrusted root. The check is at the
    feature, before the connection, rather than in `NetAccess::check_socket`, which does
    not know which tree a socket path came from. The socket's owner and peer are not
    checked.
  - A-07: `sync.sh`, `helia build` and `helia serve` need trust and say what would run.
  - A-11: a `WorkspaceEdit` changes nothing unless every file is below the server's root
    and trusted; one the server sends unasked (`workspace/applyEdit`) may change open
    buffers only. Rename and code actions, which the owner asked for, may visit files.
  - A-12: Lisp's `define-command` of a native command's name is refused, so `describe-key`
    cannot be made to show a native command's name with Lisp behind it.
    `web-set-profile-saved` is `external`. Not done: the source a Lisp command claims is
    still believed, and `process-start` outside an invoke is held to nothing.
  - A-22: the editor server's directory has a random name and is created exclusively with
    mode 0700 (`fresh_private_dir`, as the Lisp socket's), so nothing planted is reused.
  - A-24: `find_root` lost the current-directory fallback itself (SEC-0009); the Racket
    child is not started through the process choke point.

## SEC-0050 Links say where they go (P-06, P-07)

- **Date:** 2026-11-16
- **Decision:**
  - The built-in renderer does not load a `file:` stylesheet named by a page from `http:`
    or `https:` (it is left out where the page is prepared).
  - Following a link on a page the editor renders (`follow-link`), or an OSC 8 link
    (`terminal-follow-link`), says the full address in the echo area ("Following …"). It
    asks first ("Open …? the link shows github.com but goes to evil.example.") when the
    visible text names a host (a URL, or a word that reads as a host name) other than the
    address's (`www.` and case ignored), or when the address is a file, unless the link is
    on a local (`file:`) page. `core/src/link_check.rs` decides.
  - Hint following is for web view pages only, whose navigations go through WebKit and the
    navigation policy, which refuses `file:`; the built-in renderer's equivalent is
    `follow-link`.
- **Alternatives:** asking for every file link, local pages included: a local HTML manual
  would ask on every link.

## SEC-0051 Clipboard hygiene (P-09)

- **Date:** 2026-11-16
- **Decision:**
  - A pasteboard item marked `org.nspasteboard.ConcealedType`, `TransientType` or
    `AutoGeneratedType` is kept on the kill ring for one yank, then dropped; it is dropped
    as well as soon as anything else is killed, and it is never written back. Chosen over
    skipping it, which would leave a password manager's copy unpasteable into a terminal
    or a buffer.
  - edom writes text with `ConcealedType` when it is the text of such an item (the owner
    yanked it and killed it again), recognised by a keyed hash of the last 16 marked
    texts, not the texts.
  - `set-clipboard-yanks-only` (`yes`, `no`, `auto`; no key): when on, deleted text (`d`,
    `c`, `x`, `C-k`) stays in the kill ring and does not reach the pasteboard; copies (`y`,
    the copy commands) do. `auto`, the default, is on while a page of the private profile is
    open (the plan said banking; that profile is gone, WV-0034), since a page itself has no text
    to delete.
  - The kill ring's bookkeeping is in the core (`core/src/clipboard.rs`:
    `clipboard_arrived_marked`, `clipboard_write`, `take_yank`); the shell only reads and
    writes the pasteboard. A pasteboard item over 16 Mi UTF-16 units is not taken (A-20).
- **Tested:** `core/tests/clipboard.rs`; the markers on a pasteboard of the test's own,
  never the owner's (`webview` `concealed_and_transient_items_are_marked_both_ways`).

## SEC-0052 The hardened runtime (P-19)

- **Date:** 2026-11-16
- **Decision:** `sign_app` signs every executable of a bundle with `--options runtime`.
  The bundle has no entitlement:
  - WebKit's JIT runs in WebKit's own processes; edom maps no executable memory.
  - The Racket child is a separate executable from the nix store, started normally; the
    parent's hardened runtime does not reach it.
  - libghostty is linked statically.
  - Nothing in the tree uses `DYLD_*` variables.
  - The nix toolchain links `/nix/store/…-libiconv-115.100.1/lib/libiconv.2.dylib`.
    Library validation refused it ("mapping process and mapped file (non-platform) have
    different Team IDs", seen when the bundle's binary was run). Rather than the exception
    entitlement `disable-library-validation`, `use_system_libraries` points the load
    command at `/usr/lib/libiconv.2.dylib` (Apple's libiconv, the same compatibility
    version 7.0.0, in the shared cache). Any other library of the store stops the build.
- **Checked:** `scripts/check-app.sh` (run by `make-app.sh`, and `just check-app`): every
  executable `flags=0x10000(runtime)`, `codesign --verify --strict --deep`, no library of
  the store, no entitlement, no usage description. The bundle's binary ran all the
  windowed web tests through the harness (`EDOM_WEB_SHELL`, `just test-web-app`), the Lisp
  child included: 17 of 17 pass (the bundle made from the debug build, copied where
  `make-app.sh` looks for the release build, to spare a release build's disk).
- **Not checked:** the bundle opened by `open` (not allowed here); the Keychain prompt
  with the hardened runtime.

## SEC-0053 No camera, microphone or location for pages, for now

- **Date:** 2026-11-16
- **Context:** P-01 asks for usage descriptions only for what may be allowed at all.
- **Decision:** none. With `NSCameraUsageDescription` in the bundle, WebKit asked macOS for
  the camera (TCC) as soon as a page asked, before edom's question was answered (seen in the
  system log; the run was killed there, WV-0030), so macOS's own prompt may come before the
  owner's "n"; and the hardened runtime would need
  `com.apple.security.device.camera` and `…audio-input` for a yes to work. Without the
  descriptions WebKit gives pages no `navigator.mediaDevices`, which is the safest state
  and costs nothing until the owner needs a video call or an identity check in edom.
  Enabling it means adding both descriptions and both entitlements, and checking by hand
  that edom's question comes first.

## SEC-0054 HTTPS first fails closed (A-05)

- **Date:** 2026-11-16
- **Context:** WV-0028's fallback to `http:` fired on any failure, a bad certificate
  included, so an attacker on the network could turn a TLS failure into a plain page; the
  in-memory stores (WV-0024) forget HSTS at every restart.
- **Decision:** `Event::Failed` carries the `NSURLErrorDomain` code. A public host name
  falls back only after a failure to connect (`-1004`, `-1001`, `-1005`), never after a
  TLS or certificate failure (`-1200` to `-1206`); an address, a local name or an explicit
  port typed without a scheme still falls back after any failure (they are not upgraded
  on their own either, WV-0028). Never on a private page. Never for a host that served the
  profile over `https:` before: (profile, host) of every `https:` document is kept in
  `<web dir>/https-hosts` (`0600`), except for `private`, which never falls
  back anyway. The fallback still says so in the echo area instead of asking.
- **Tested:** `core/tests/web_bar.rs`.

## SEC-0055 Pastes that would run as typed ask (A-15)

- **Date:** 2026-11-16
- **Decision:** a yank into a terminal whose program has not turned on bracketed paste
  asks first when the text has a line break, a carriage return or an escape.

## SEC-0056 The old plain cookie stores are moved once (A-23)

- **Date:** 2026-11-16
- **Decision:** when the move of WV-0027 finishes with nothing left behind, it writes
  `<web dir>/legacy-moved`, and it is never run again, so a binarycookies file planted at
  one of the four known paths later is not imported. Rollback of a jar is not addressed.
  *Since SEC-0065 rollback is refused, and the import also needs a `default` jar that
  was never saved.*

## SEC-0057 Gestures are the owner's (A-10)

- **Date:** 2026-11-16
- **Decision:** `edom.js` counts only trusted `mousedown` and `touchstart` events as a
  gesture, so a page cannot take the keyboard by dispatching one and focusing a field. The
  other page events it listens to only refresh the mirror or the cursor.

## SEC-0058 The F-27 question: where the bundle's Lisp comes from (P-19)

- **Date:** 2026-11-16
- **Decision:** the development bundle keeps `EDOM_ROOT` pointing at the checkout. A bundle
  meant for daily banking should copy `lisp/` (compiled) into `Contents/Resources` at build
  time and look only there, so what runs is what was built and signed; it is then covered
  by the bundle's signature and `codesign --verify` notices a change. Not built yet: it
  needs `find_root` to prefer the bundle's resources and P-13's removal of the
  current-directory fallback, and it makes every Lisp edit need a rebuild, which the owner
  may not want for the development bundle. Both kinds can coexist (`make-app.sh --release`
  later).
- **Built (2026-11-16, SEC-0073):** the other way round: the bundle runs its own Lisp by
  default, and `make-app.sh --dev-lisp` makes the development bundle.

## SEC-0059 Only the owner's keys enable or grant a web extension

- **Date:** 2026-11-16
- **Context:** An extension runs code in every page it is granted, with access to what
  they show (WV-0035). Enabling one must be the owner's act, not a Lisp package's.
- **Decision:**
  - `web-extension-enable` and `web-extension-private` are `external` and take no
    argument: a caller can only put the question.
  - Their questions, and every question an extension asks later, are owner-only prompts
    (`Prompt::owner_only`): `exit-minibuffer` and `exit-minibuffer-with-input` refuse to
    accept them unless they ran from a key (`Invocation::last_key`), so `run-command` from
    Lisp is refused ("Only a key typed by the owner answers this question"). `n` is the
    first candidate, so a bare `RET` declines. This closes, for these prompts, the gap
    SEC-0001 leaves open for the trust question.
  - Nothing in the protocol enables, grants or loads an extension; there is no Lisp
    access to the extensions file.
- **Residual:** a Lisp package can still edit the input of an open owner-only prompt
  (`ops` on the minibuffer) before the owner presses `RET`; the prompt names what is
  granted, and the owner's key accepts what is shown. P-16 closes that.
- **Tested:** `core/tests/web_extensions.rs`.

## SEC-0060 An extension's code signature is checked before it is read, every run

- **Date:** 2026-11-16
- **Decision:**
  - Every app extension found is checked with the Security framework, as `codesign
    --verify --deep --strict` does (`SecStaticCodeCheckValidity` with
    `kSecCSCheckAllArchitectures | kSecCSCheckNestedCode | kSecCSStrictValidate`), against
    the requirement `anchor apple generic` (Developer ID, the App Store or Apple
    Development), and must name a team (`kSecCodeInfoTeamIdentifier`). One that fails is
    listed as refused and cannot be enabled. The check runs on the discovery thread.
  - The team is recorded when the owner enables the extension and compared at every
    start: an extension signed by another team since is not loaded until the owner enables
    it again. An ad hoc signature (no team) is accepted only with `--web-extension-apps`,
    which only scripted runs take.
  - Not covered: the bundle can change between the check and WebKit's reading of it (a
    process of the owner can write `/Applications`); WebKit reads the resources after the
    check, at start.
- **Tested:** the windowed test refuses an extension changed after signing ("a sealed
  resource is missing or invalid"); the team comparison in `core/tests/web_extensions.rs`.

## SEC-0061 What an extension gets, and what edom does not

- **Date:** 2026-11-16
- **Decision:**
  - An extension's secrets stay in its own pages and storage: edom does not mirror an
    extension's own pages into the tree (no `edom.js` in them), does not read its storage,
    and implements no native messaging (`sendMessage` to an application,
    `connectUsingMessagePort`), so there is no channel from an extension to edom's code.
    The popup's view is WebKit's and carries none of edom's scripts.
  - Its content scripts run in their own world in the page. What they put in the page's
    document (a dropdown) is mirrored as any page content is, and the mirror's rules for
    form values stay (WV-0033): a password field filled by the extension is never mirrored.
  - Private pages get no extension unless the owner allows one (WV-0037), and then its
    storage there is in memory.
  - An extension's pages are not kept in the session; its base URL differs per install.

## SEC-0062 Secrets at rest: what protects them, and from whom

- **Date:** 2026-11-16
- **Context:** The owner: "are the keys to access encrypted things stored safely? Ensure
  that a malicious actor can't bypass the security measures so far." A review of
  everything that guards secrets at rest and the key to them (SEC-0062 to SEC-0068). The
  experiments behind it are in `docs/experiments/keychain/`.
- **What holds.** Against a process that *reads* the owner's files (a backup, a
  file-scraping script, another user, a stolen disk image without the keychain): the jars
  are AES-256-GCM under a key that only the Keychain releases, and only to a program that
  satisfies edom's designated requirement; the hardened runtime (SEC-0052) keeps other
  processes out of edom's memory (no `get-task-allow`, library validation, `DYLD_*`
  ignored). That is what WV-0024 set out to do, and it holds.
- **What does not, against a process of the owner's that *writes*.** Found in this review:
  1. **The signing identity is the root of trust (Medium).** The Keychain trusts any
     program whose signature satisfies `identifier "local.edom.app" and anchor apple
     generic and certificate leaf[subject.CN] = "Apple Development: …"` (WV-0029). Any
     process of the owner can make such a program: `codesign -s "Apple Development"`
     uses the private key in the login keychain, and the scripted bundle builds of this
     work signed with it without anyone answering a prompt, so the key is open to
     `codesign` without one. Such a program then reads "edom Safe Storage" silently. Not
     fixable in edom; the owner's step is in SEC-0068.
  2. **A file keychain item's secret can be overwritten by any program (Medium).**
     Measured on a temporary keychain: program B, not on the item's access list, could
     not read A's item (`errSecAuthFailed` with prompts turned off), but `SecItemUpdate`
     from B replaced its secret and its attributes with no prompt, also after A had
     restricted the `encrypt` entry of the access list to itself. Only deleting it was
     refused ("Invalid attempt to change the owner of this item"). So another program
     can put a key it knows in edom's item. SEC-0064 makes edom notice when jars exist;
     it cannot when the attacker also removes them and the key check.
  3. **Before edom's first run, a process can plant a whole consistent state** (an item
     with a key it knows, a key check, jars). Nothing on disk or in a file keychain can
     tell that from edom's own. The data protection keychain would (other programs cannot
     write an item of edom's access group), and it needs a provisioning profile
     (SEC-0063).
  4. **The Lisp of the checkout (F-27, SEC-0058)** runs with the owner's rights and can
     read and drive every page (F-04). A process that edits `lisp/` or the init file gets
     the logged-in pages without the key. The same goes for `~/.zshrc` and edom's
     terminals. Until the bundle carries its own Lisp, this is the widest door.
- **Decision:** close what edom can close (SEC-0063 to SEC-0067), say plainly what it
  cannot, and give the owner the steps (SEC-0068). The threat model's row for "another
  process of the same user" is updated in the threat model (`docs/threat-model.md`).

## SEC-0063 The Keychain item: how it is made and when it is refused (A-14)

- **Date:** 2026-11-16
- **Made:** a generic password, service `edom Safe Storage`, account `cookies`, 32 random
  bytes from the system's generator, `kSecAttrSynchronizable` false, and
  `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` where the keychain takes it (the login
  keychain does; on `errSecParam` the item is made without it). Its access list, as
  macOS makes it for `SecItemAdd`: `decrypt` for the program that made it alone,
  `encrypt` for any application (which is how B could overwrite it, SEC-0062), and
  `change_acl` for none without the keychain's password. Checked with
  `security dump-keychain -a` on a temporary keychain.
- **Read:** before the secret is read, the item's access list is read (it needs no
  authorisation and so asks nothing): an item whose `decrypt` entry allows any
  application, or names a program of the system's that any process can run
  (`/usr/bin/security`, anything under `/usr/bin`, `/bin`, `/usr/sbin`, `/sbin`,
  `/usr/libexec`, `/System`), is refused, with what to do. edom never makes such an item;
  another program making it with `security add-generic-password` does (with `-A`, or by
  default for `/usr/bin/security` itself). An item refused this way never causes a
  prompt. Old builds' own entries (ad hoc builds by their `cdhash`) are not refused.
- **The data protection keychain** would close SEC-0062 2 and 3: its items belong to an
  access group, and only programs with that group in their signed entitlements can read
  or write them. Checked: a program signed (ad hoc) with a `keychain-access-groups`
  entitlement and no provisioning profile is killed by macOS at launch (`Killed: 9`); the
  entitlement is restricted, so it needs a profile, also with the Apple Development
  certificate. A program without the entitlement gets `errSecItemNotFound` for a read
  and `errSecMissingEntitlement` for an add (WV-0026). The code already tries it first,
  so a bundle signed with a profile would use it with no change here. Getting one is the
  owner's step (SEC-0068).
- **Tested:** `cargo test -p edom-webview -- --ignored temporary_keychain` (needs the
  security daemon, so ignored by default; runs against a keychain file made in a fresh
  temporary directory with `security create-keychain`, deleted after, never on the search
  list, with prompts turned off for the process): made, found, kept with its state, items
  made by `security` with `-A` or for itself refused, 20 saves with the generation kept in
  the item in 0.31 s.

## SEC-0064 A key check beside the jars, and the state kept with the key

- **Date:** 2026-11-16
- **Decision:**
  - `<web dir>/key-check` holds an HMAC-SHA-256 of a fixed label under the key (not
    secret). A key that does not match it is refused: no jar is read, set aside or
    written in that run, and the echo area says the item was changed or replaced. Before,
    such a key set every jar aside and sealed new ones under it, so a program that wrote
    its own key into the item (SEC-0062 2) read every cookie set from then on.
  - With no key check (the first run of this build, or it was removed): a key edom just
    made, or a test's, writes one. A key edom found is kept only if a jar there opens with
    it, or the state in the item shows edom used it; a found key with no jars and no state
    is refused ("edom has no record of making the Keychain item"), which is the audit's
    A-14 case of an item made before edom's first run. The owner deletes the item in
    Keychain Access, losing nothing (there are no jars), and edom makes a new one.
  - The item's secret is now the key followed by a state: `edom-state 1` and one line per
    jar or sealed file with the newest generation written (SEC-0065, SEC-0066). It is
    rewritten with `SecItemUpdate` after each save (about 15 ms, on the writer thread). The
    key bytes never change. A program that cannot read the item cannot change the state
    without changing the key, which the key check catches. Builds before this one read the
    longer secret as "not a 32-byte key" and refuse it (they do not make a new one).
    `SecItemUpdate` does not prompt; a failure is said once, and the jars are still
    written (a jar newer than the recorded generation is accepted).
- **Residual:** a program that writes its own key into the item and also replaces the key
  check and removes the jars is not caught (SEC-0062 3); the owner sees every site logged
  out.
- **Tested:** `webview` `a_changed_or_unknown_key_is_refused`,
  `the_memory_key_store_keeps_its_key_and_can_refuse`, and the temporary keychain tests.

## SEC-0065 Jar format 2: generations against rollback (A-23); the files

- **Date:** 2026-11-16
- **Decision:**
  - A jar is `edom-jar`, version 2, the generation (8 bytes), a random 96-bit nonce and the
    AES-256-GCM ciphertext. The additional data is the magic, the version, the profile, the
    purpose `cookies` and the generation, so a jar relabelled as newer does not open. The
    jar key is HMAC-SHA-256 of `edom jar key 2` under the Keychain secret; the file tags
    and the key check use other labels, so no key serves two algorithms.
  - The generation counts the profile's saves. The newest is kept in the Keychain item
    (SEC-0064). A jar older than it (an older copy put back to restore a session the
    owner logged out of) is set aside as `cookies.jar.bad` and the profile starts empty,
    with a message. Removing a jar keeps its generation, so the old copy stays refused.
    A version 1 jar is read while no generation is recorded, and written as version 2 at
    the next save; after that it is refused like any older copy.
  - Nonces: random per seal, a few thousand seals a day under one key, far under the 2^32
    the standard allows for random 96-bit nonces.
  - The legacy import (WV-0027) runs only while the `default` jar has never been saved by
    this format, as well as only without the `legacy-moved` marker (SEC-0056). The marker is
    a file anyone can remove; the generation is not.
  - `write_private` makes its temporary file with `O_CREAT|O_EXCL` under a per-process
    counter (a file or link already there is removed, never followed or reused), flushes
    it, renames it over the target and flushes the directory. A link put where the jar
    goes is replaced, not written through. A jar that is not a plain file is set aside.
    Modes as before: files 0600, directories 0700.
- **Tested:** `webview` `an_older_copy_of_a_jar_is_refused`, `version_1_jars_are_read_once`,
  `a_sealed_jar_opens_with_its_key_profile_and_generation_only`,
  `every_changed_byte_is_detected`, `a_link_in_the_way_is_not_followed`,
  `a_store_that_cannot_keep_the_generations_is_said_once`, `the_keys_are_derived_apart`,
  and in `legacy` the import refused once the jar was saved, marker or not.

## SEC-0066 Which other files need integrity: extensions and permissions are sealed

- **Date:** 2026-11-16
- **Context:** The files beside the jars and the session, and what a process that edits
  them gets:
  - `extensions` (WV-0035): an enabled extension with its grants. Adding a line loads an
    extension of the writer's choosing into every `default` page, with `cookies` and
    `<all_urls>`, which reads the session cookies (HttpOnly too) without the key.
    Integrity matters most here. The extension must still pass SEC-0060, which any
    process can satisfy by signing with the owner's identity (SEC-0062 1).
  - `permissions` (WV-0030): camera, microphone, motion per origin. Adding a line grants
    a site one of them without a question (moot while SEC-0053 gives pages no camera).
  - `trust` (SEC-0001): adding a directory makes edom run its code. The writer runs code
    as the owner already; what it gains is code under edom's privacy grants (Documents,
    Desktop, Downloads). It gets the same by editing `~/.zshrc` (edom's terminals), the
    init file, or `lisp/` (F-27).
  - `https-hosts` (SEC-0054): removing a host lets HTTPS-first fall back to `http:` for it
    after a connection failure. Removing is the attack, and a tag cannot bring back a
    removed line any more than a removed file.
  - `session.sexp`, `undo-history/`: confidentiality (scratch text, deleted text, page
    URLs without their query) more than integrity; 0600, not encrypted (F-07, F-08).
    Edited, the session can open a URL in a page of the `default` profile at start.
  - Extension storage (WV-0037): WebKit's files under `~/Library/WebKit/local.edom.app`
    (0700 here, checked by its metadata only), plain. What is in it is the extension's:
    the password manager keeps its vault encrypted under the master password.
  - Bookmarks: being added by another workstream at the time of writing; not reviewed.
- **Decision:** in the owner's run the `extensions` and `permissions` files are sealed:
  their last line is `edom-tag`, the generation and an HMAC-SHA-256 (under a key derived
  from the Keychain secret) of the purpose, the generation and the body. One whose tag
  does not hold, that is sealed for the other purpose, or that is older than the last one
  written is not used, with a message, and what it granted is asked again. A file with no
  tag is taken once, while no sealed one was ever written (the upgrade from earlier
  builds), and sealed at the next change. The editor reads neither until the key is in
  (`Editor::web_files_wait_for_seal`, `set_web_file_seal`); what is enabled or granted
  meanwhile is kept and written when it comes. Without a key in the run (refused), they
  are not read or written. Runs without a web directory (tests, scripts) read them plain.
- **Not sealed, and why:** `trust` (read before the key, and sealing it alone changes
  nothing while the init file, `~/.zshrc` and the checkout's Lisp are as writable; worth
  doing with SEC-0058), `https-hosts` (above), the session and undo histories
  (confidentiality: encrypting them with the vault is possible and left for later).
- **Tested:** `core/tests/web_extensions.rs`
  `the_extensions_file_is_used_only_as_edom_sealed_it`,
  `the_extensions_file_waits_for_the_seal`,
  `the_permissions_file_is_used_only_as_edom_sealed_it` (with a test seal); the vault's
  tags in `webview` `sealed_files_open_only_as_written_and_newest`.

## SEC-0067 Bypass paths: who can get the key, or the pages, without it

- **Date:** 2026-11-16
- **Checked:**
  - **The hardened runtime** (SEC-0052): the bundle has no entitlement at all
    (`scripts/check-app.sh` fails on any), so no `get-task-allow` (no debugger attaches,
    no core file is written for it), library validation is on, and `DYLD_*` variables are
    ignored. `target/edom.app` (the owner's): `flags=0x10000(runtime)`, team `VH93XTFL6F`,
    no entitlements.
  - **The signed binary with arguments.** Any process of the owner can start
    `edom.app/Contents/MacOS/edom-shell` with arguments, and the Keychain releases the key
    to it. Before this change `--script` with `--web-dir` pointing at the owner's jars
    opened them with the Keychain's key and let the script drive the pages, and
    `--web-inspectable` let Safari's Web Inspector read every cookie. **Fixed:** a run
    driven by a script (`--script`, `--bench-keys`, `--exit-after-ms`), open to the Web
    Inspector, or given `--web-extension-apps` keeps cookies in memory and never asks the
    Keychain, unless it brings `--web-test-key`; a test key on the owner's directory is
    refused by the key check (SEC-0064) instead of setting the jars aside. `EDOM_ROOT` from
    the environment still picks the Lisp (F-27).
  - **The Lisp child** (Racket, unsigned, from the nix store): a separate process. Nothing
    in the protocol carries the key, a cookie or a jar; the script edom runs in pages is
    fixed text (`web_eval`), so Lisp cannot run JavaScript in a page to read
    `document.cookie`. It can read the mirror (no password fields, WV-0033) and drive pages
    (F-04, P-18), which is the door of SEC-0062 4.
  - **`edom-edit`**: a 0700 directory and socket; it opens files, nothing else.
  - **Extension contexts**: no native messaging and their pages are not mirrored
    (SEC-0061); they get the cookies of the sites they are granted, as in Safari.
  - **Logs and messages**: `Key` and `Vault` print as `Key(..)` and `Vault(..)`; no error
    names a key or a cookie value; the key never enters the tree, the session or the
    mirror. `--web-test-key` puts a key on the command line, for tests only.
- **Tested:** `shell` `only_the_owners_plain_run_opens_the_jars_with_the_keychains_key`.

## SEC-0068 The key in memory, and what the owner must do

- **Date:** 2026-11-16
- **In memory:** the master key, the derived keys and every buffer that held the secret
  (the item's bytes, the plain text of a jar) are overwritten when dropped (`zeroize`).
  Not wiped: the copies inside the Security framework (`NSData` it makes for an add or an
  update, the `CFData` it returns), `ring`'s AES and HMAC key schedules (made per use and
  dropped), and the cookies themselves, which live in WebKit's network process and in
  `Vec<Cookie>` on their way to the jar. A process that can read edom's memory has the
  cookies anyway; the hardened runtime is what keeps it out. Core files: none for a
  program without `get-task-allow`, and `ulimit -c` is 0 by default (not tried).
- **What the owner must do** (none of it can be done by edom):
  1. **Protect the signing key** (SEC-0062 1). In Keychain Access, the private key of the
     "Apple Development" certificate, Access Control: remove `codesign` from "Always allow
     access by these applications" and choose "Confirm before allowing access" (or keep
     the identity in a keychain of its own that locks after a few minutes). Each build
     then asks once. Until then, any program the owner runs can make a program the
     Keychain takes for edom.
  2. **A provisioning profile, to use the data protection keychain** (SEC-0063). In Xcode,
     with the team of the certificate (a free personal team is enough for a development
     profile on this Mac): an App ID `local.edom.app` with the Keychain Sharing
     capability, a macOS development profile for this Mac. Then `sign_app` would embed it
     (`Contents/embedded.provisionprofile`) and sign with `keychain-access-groups` =
     `<TEAM>.local.edom.app`; the code already prefers that keychain. Moving the existing
     key into it needs a step of its own (read from the login item, write to the new one,
     delete the old one) that is not written yet.
  3. **Ship the Lisp in the bundle for the banking build** (SEC-0058), so that a process
     that edits the checkout does not get the pages.
  4. **After the first run of this build**, check the echo area: a refused key (SEC-0063,
     SEC-0064) says why and what to delete.

## SEC-0069 Every program is run for a principal that may run it (P-16)

- **Date:** 2026-11-16
- **Context:** F-04: `ProcessAccess::check` allowed everything without a policy, and no
  host installed one. A Lisp package could run `curl` or `sh`; a core feature could be
  made to run any program a bug or a project's data named.
- **Decision:**
  - The choke point checks a table of grants (`core/src/grants.rs`) after trust and before
    the host's policy, which stays for hosts and tests. It is shared by every copy of the
    choke point, so worker threads see the same table, and it never blocks.
  - **Core features** run only their own programs, compared by file name: `pickers` rg;
    `vc` git, jj (vc ran as `pickers` before); `direnv` direnv; `lsp` the configured
    servers (the defaults, and whatever `set-lsp-servers` names); `helia` helia and a
    trusted tree's `sync.sh`; `agda` agda (and the input method's agda); `bookmarks`
    sqlite3; `terminal` the configured shell, else the login shell; `evil-ex` sh;
    `caffeinate` `/usr/bin/caffeinate`, compared whole, so no other `caffeinate` and none
    found on `PATH` (added by decision 0038). A setting adds its program when it is set. Anything else is refused with
    `process-denied`, naming the feature.
  - **Lisp packages** run nothing unless granted. A refusal is immediate
    (`process-denied`: "Lisp command foo of package P may not run curl: the owner has not
    allowed it (list-grants)"), and the editor queues a question asked between commands,
    after trust questions: "Lisp command foo of package P wants to run curl. Allow it?"
    with `no` (first: a bare `RET` declines), `once` (the next start) and `always` (kept).
    It is an owner-only prompt (SEC-0059): `exit-minibuffer` from Lisp is refused. `no`,
    or leaving the prompt, is remembered until edom quits. Grants are per package and
    exact program name; outside a command the package is the one the runtime names
    (SEC-0071), so `process-start` from an init file or a callback needs a grant too.
  - **Lisp may not touch an owner-only question.** While one is open, a Lisp batch on the
    minibuffer (text, or a tree operation on it or an ancestor) and a `run-command` in it
    are refused with `effect-denied`. This closes SEC-0059's residual.
  - **Kept** in `~/Library/Application Support/edom/grants`, one `kind TAB package TAB
    target` per line, sealed with the cookie key's tag (SEC-0066) under the purpose
    `lisp-grants`. Unlike the extensions file, a grants file with no tag is never taken
    once a seal is in the run (`FileSeal::open_new`): there was no unsealed version to
    upgrade from. It is read once the seal is in; what is granted meanwhile is kept and
    written then. Scripted and measured runs keep grants in memory.
  - Commands: `list-grants` (the buffer `*grants*`: what was granted, and each feature's
    programs) and `revoke-grant`. No keys.
- **Not through the choke point:** the Racket child itself (`lisp-host`), the daemon of
  terminal sessions (`edom-ptyd`, started from beside the executable by the terminal
  crate), the blocker's rule compiler (the shell binary itself) and the screen capture
  of the windowed tests. Each is a fixed program of edom's. nix-rebuild, when it lands,
  adds its feature and program to the table.
- **Alternatives:** Holding `process-start` until the owner answers (a reply out of
  order, and a Lisp command waiting on a prompt); a list of shells for the terminal (the
  setting is the owner's anyway).
- **Tested:** `core/tests/grants.rs`, `core/src/grants.rs`,
  `tests/integration/tests/processes.rs`.

## SEC-0070 Network and files: the renderer's pages, Lisp packages and web views (P-17)

- **Date:** 2026-11-16
- **Decision:**
  - **The built-in renderer.** `NetAccess::check` takes a principal (`NetPrincipal`): the
    owner (a page opened, a link followed, a bookmark, the session) may fetch `http:`,
    `https:` and `file:`; a stylesheet is its page's, and may not be a `file:` from a web
    page (P-06, now at the choke point too) nor a local or private host from a public
    page; the blocker fetches only `http:` and `https:`. A redirect of an allowed fetch is
    not checked again (ureq follows it).
  - **Local and private** (`core::net::is_local_host`, `webview::guard`): a one-label
    name, `localhost` and `*.localhost`, `*.local`, `*.home.arpa`, `*.internal`,
    Tailscale's `*.ts.net`; 127.0.0.0/8, 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16,
    169.254.0.0/16, Tailscale's 100.64.0.0/10, 0.0.0.0; `::1`, `::`, fc00::/7,
    fe80::/10 and mapped IPv4 addresses. The owner's home stack and tailnet count as
    local (the owner's request, 2026-11-16).
  - **Web views** get a content rule list of their own (`webview/src/guard.rs`), in
    every view of every profile, whether the blocker applies to the site or not. For each
    kind of local host (WebKit's filters have no alternation, so 23 patterns), it blocks
    every subresource type (scripts, styles, images, fonts, fetches, media, sockets,
    pings, popups, other) and documents in child frames, `unless-top-url` the page is on
    a local host itself. Only `http(s):` and `ws(s):` URLs are matched (2026-11-17,
    WV-0046: matching any scheme took an extension's `webkit-extension://<uuid>/`, a host
    of one label, for the home network's and blocked password managers' frames on
    public pages). Top-level navigations are never blocked: a local address the
    owner types, bookmarks or restores loads, and its page reaches its own origin and the
    rest of the home stack. The list is compiled in edom's process (it is small) under an
    id that changes with its text; no view loads anything before WebKit has answered
    about it, and if WebKit refused it the pages load without it, said on stderr. This
    protects `helia serve`, edom's own servers, dev servers and the home stack from
    public pages (F-19); DNS rebinding through a public name that resolves to a local
    address is not covered (that is helia's `Host` check).
  - **Lisp packages.** The core gives Lisp no network and no files beyond the buffers it
    shows (there is no protocol request for either). What a package reaches is Racket's:
    a file given to the runtime with `--package` (`HostConfig::packages`) is loaded
    under `runtime/package.rkt`'s guard, and so are its commands, hook handlers and
    process callbacks: a security guard (files below its own directory; reading also the
    Racket installation, the compiled-file roots and the collections; no network; no
    `subprocess`; no links) and a weaker code inspector for its own modules and its code,
    so `ffi/unsafe` and the runtime's protected exports are out of reach. A refusal raises
    in the package and is told to the core (`access-refused`, protocol 5), which asks the
    owner the same way as for programs ("Lisp package P wants to reach example.com on the
    network", "... to read and write files in DIR"); `once` holds until edom quits,
    `always` is kept in the grants file; the core tells the runtime (`grant`). The init
    files (edom's `lisp/init/main.rkt` and the owner's `init.rkt`) are the owner's and run
    unguarded. "Files the owner opens" are reached through their buffers, not the file
    system.
- **Not covered:** modules a guarded package requires lazily after it has loaded get the
  normal inspector (the guard still holds); the guard is Racket's, inside one process
  with the owner's rights, so a bug in Racket's sandboxing is a way out; a package can
  still drive pages and run native commands through the protocol as any Lisp can, held
  to its commands' effect classes (P-22).
- **Tested:** `webview/src/guard.rs` (patterns against URLs, the JSON), the windowed
  `webkit_takes_the_local_network_rule_list` (WebKit compiles it, and refuses a list
  with alternation), every windowed test (their pages are on 127.0.0.1 and load their
  own subresources), `core/src/net.rs`, `lisp/runtime/tests/package-test.rkt`.

## SEC-0071 Lisp packages are principals; describe-key names the one that defined a command (P-22, P-23)

- **Date:** 2026-11-16
- **Context:** A Lisp command could claim any source file in `define-command`, and the
  core recorded no more than the claim (A-12's open part). Grants need a principal.
- **Decision:**
  - Every file the runtime loads is a package, named as source files are (relative to the
    root when inside it). While it loads, and while its commands, hook handlers and
    process callbacks run, the runtime's `current-package` is its name; `define-command`
    and `process-start` carry it (`package`, protocol 5). The parameter is a protected
    export, so a guarded package cannot set it to another's name.
  - The host accepts a named package only if it is one it had the runtime load (its
    `--init` files, its `--package` files, the default init); anything else is
    `(unknown)`. Inside an invoke the core goes by the package that defined the command,
    not by what the runtime says.
  - `describe-key` and `describe-command` say "defined at FILE:LINE by Lisp package P",
    or, when the claimed file is not in the package's directory, "defined by Lisp package
    P (claims file FILE:LINE)". `KeyDescription::package` carries it.
  - Effect classes (SEC-0006) are tied to principals: a refusal names the command and
    its package; `process-start` outside a command is no longer held to nothing (it needs
    the package's grant); `remove-node` on a live page is `external` (SEC-0075).
- **What remains for invariant 4:** page access as a grant (a package sees and drives
  pages only of origins it was granted; the private profile never by default); `ops`,
  queries and `run-command` outside a command held to a class by package; the clipboard
  and secrets as grants; an audit log of grants and refusals as nodes of the tree; agents
  and page origins as principals of the same broker; packages in a process (or a place)
  of their own instead of Racket's guard in the shared runtime; elisp-lite libraries as
  packages of their own (today they run inside the edom command that calls them).
- **Tested:** `core/tests/grants.rs` (`describe_key_says_when_a_command_claims_another_file`),
  `tests/integration/tests/processes.rs`, `lisp/runtime/tests/package-test.rkt`.

## SEC-0072 The owner's init file is checked and its changes are said

- **Date:** 2026-11-16
- **Decision:** `~/Library/Application Support/edom/init.rkt` is loaded only if, links
  followed, it is a regular file owned by the owner or root, and neither it nor its
  directory is writable by the group or others (`check_init_file`); otherwise it is not
  loaded and the echo area and stderr say why. Its SHA-256 is kept in `init.rkt.digest`
  beside it, sealed with the cookie key's tag (`lisp-init-digest`, strict as SEC-0069).
  Once the seal is in, a digest that differs from the last start's, or a record that does
  not open, is said in *Messages*: "init.rkt changed since last start (...): check that
  the change is yours", and the new digest is kept. The file is still loaded: the owner
  edits it, and refusing a changed file would refuse every edit.
- **Not covered:** the files `init.rkt` requires; a change made and reverted between two
  starts; the run in which a change first loads (it is said, not stopped).
- **Tested:** `core/tests/grants.rs` (`a_change_to_the_init_file_is_said_once_the_seal_is_in`).

## SEC-0073 The bundle runs its own Lisp (F-27, SEC-0058 built)

- **Date:** 2026-11-16
- **Decision:** `make-app.sh` copies the compiled `lisp/` tree (tests left out) into
  `Contents/Resources/lisp`, and the fetched Elisp libraries, after their checksums,
  into `Contents/Resources/third_party` (local only; they are never committed), makes
  both read-only, and signs them with the bundle. `find_lisp_root`: inside a bundle that
  has its own Lisp, that copy, whatever `EDOM_ROOT` says. `--dev-lisp` (or
  `EDOM_DEV_LISP=1`, which `make-app.sh --dev-lisp` sets in `LSEnvironment` with
  `EDOM_ROOT`) runs the checkout's Lisp instead; such a run, like a scripted one, never
  opens the jars with the Keychain's key (SEC-0067), since whoever sets the flag chooses
  the Lisp. `check-app.sh` checks the copy is there, compiled and read-only. Outside a
  bundle nothing changed.
- **Not built:** a check at start that the bundle's Lisp matches its signature (codesign
  `--verify` does; a start does not run it). `just app` has to be run after Lisp changes.
- **Tested:** `engine/src/root.rs` (`a_bundle_runs_its_own_lisp`); `copy_lisp` was run
  on a scratch directory. The bundle itself was not built in this work (disk).

## SEC-0074 A socket a project names must be the owner's (F-19)

- **Date:** 2026-11-16
- **Decision:** helia's sync client and daemon client (`NetAccess::connect_rpc`, the
  one-shot request) connect only to a path that is a socket owned by the owner, and then
  only if the process that accepted runs as the owner (`getpeereid`, through
  `edom_terminal::peer_uid`). A `.helia/sync/socket` naming Docker's or another user's
  socket is refused with "Cannot connect to ...".
- **Alternatives:** Refusing paths outside the project (the daemon's socket can live
  elsewhere by setting).
- **Tested:** `core/src/net.rs` `only_a_socket_of_the_owners_is_connected_to`.

## SEC-0075 Removing an element of a live page is external

- **Date:** 2026-11-16
- **Decision:** `remove-node` of an element of a live web page asks the page to remove it,
  which undo does not put back, so it needs `external` (SEC-0006's open item). Making undo
  restore it would need the page's document to take the subtree back, which edom does not
  control. `zap-element` is declared `external`; on the built-in renderer's pages its
  removal is still undone.
- **Tested:** the windowed `lisp_commands_read_and_change_a_live_page_through_the_tree`.

## SEC-0076 Pinned certificates for the home network; plain http there

- **Date:** 2026-11-16
- **Context:** The owner's self-hosted apps on the LAN and the tailnet are opened typed,
  bookmarked and from the session; many have self-signed or private-CA certificates,
  which WebKit refuses and HTTPS first never falls back from (SEC-0054).
- **Decision:**
  - The web view's navigation delegate answers server-trust challenges for local or
    private hosts only (SEC-0070's list): it notes the server's own certificate (SHA-256
    of its DER, and its subject) and, if the owner pinned exactly that certificate for
    that host in the view's profile, trusts it (`credentialForTrust:`). Every other
    challenge, and every public host, gets WebKit's default handling.
  - When a navigation to a local host then fails with a certificate error
    (`NSURLErrorServerCertificate*`, `SecureConnectionFailed`), the view reports the
    certificate, and the editor asks, owner-only: "nas.local presented a certificate
    WebKit does not trust: SHA-256 AB:01:..., SUBJECT. Trust this certificate for
    nas.local? (yes / no)". `no` is first. `yes` pins it for that host and profile and
    reloads the page. If a different certificate was pinned, the question says the
    certificate CHANGED, and *Messages* gets a WARNING with both fingerprints. A public
    host is never asked about.
  - Pins are kept in `<web dir>/certificates` (profile, host, fingerprint), sealed under
    `web-certificates` (strict); the private profile's are kept for the run only.
  - `http:` to local and private hosts, Tailscale's included, is not upgraded by HTTPS
    first and loads as it is; the bar says "not secure".
- **Not verified:** the challenge and the failure on a real self-signed server (no TLS
  server in the tests); whether WebKit asks the delegate again for a connection it
  already refused in the same run.
- **Tested:** `core/tests/web_bar.rs` (the question, owner-only, a changed certificate,
  public hosts, `http:` on the home network), `core/src/web/certs.rs`.

## SEC-0077 The signing key's "always allow" is not detected

- **Date:** 2026-11-16
- **Context:** SEC-0068 1 asks the owner to stop `codesign` from using the signing key
  without a prompt. edom could tell him if it has not.
- **Decision:** not built. Reading a key's access list (`SecKeychainItemCopyAccess`,
  `SecACLCopyContents`) does not prompt, but it means looking up the owner's signing
  identity and its private key in his login keychain at every start, and the partition
  list (`apple-tool:`) decides as much as the access list, so a check would say "fine"
  when `codesign` still signs without asking. Neither can be tried here without reading
  the owner's keychain. The owner checks it himself: `security dump-keychain -a
  ~/Library/Keychains/login.keychain-db` lists, under the key of "Apple Development",
  the applications allowed without a prompt; `/usr/bin/codesign` must not be among them
  (or: build twice; the second build must ask).

## SEC-0078 The bookmark sync: a principal of its own, and secrets in the Keychain

- **Date:** 2026-11-17 (WV-0055)
- **The principal.** `NetPrincipal::CoreOrigin { what: "bookmark sync", origin }`: only
  the origin (scheme, host, port) of the URL the owner's init file set, `https:` only
  (`http:` to 127.0.0.1 for tests), allowed on local and tailnet hosts because the owner
  named it. No redirect is followed, so a server cannot send the password elsewhere.
  Basic auth goes only over TLS (ureq with rustls and the web's roots: `tailscale serve`
  has a public certificate; a self-signed server would fail, since SEC-0076's pins are
  the web views'). Lisp cannot use the principal; only the native commands do.
- **The secrets.** The WebDAV password and floccus's passphrase are read by
  `bookmarks-sync-set-password` and `bookmarks-sync-set-passphrase` in a secret prompt
  (`Prompt::secret`): the input is drawn as bullets (`Buffer::is_concealed`), kept in no
  minibuffer history, accepted only by a key the owner pressed, and when the prompt
  closes the input is emptied and every text the transaction log recorded for the
  minibuffer since it opened is overwritten with bullets. The answer goes over a channel
  to the sync's thread, which keeps it through `core::secrets::Secrets`: in the app,
  `shell::secrets::KeychainSecrets`, a generic password per secret (service `edom
  Secrets`, account `bookmark-sync password USER@ORIGIN` or `bookmark-sync passphrase
  URL`) made and read as the cookie key's is (SEC-0063: not synchronised, this device
  only, an item whose access list lets any program read it refused). Every other run
  (scripted, measured, `--dev-lisp`, the Web Inspector, extensions from a directory, a
  `--bookmark-file` of its own) and every test keeps them in memory (`MemSecrets`).
  Never in a file, the session, *Messages* or a log; the Keychain is read on the sync's
  thread only, so a prompt never holds up input.
- **Residual:** the secret is in edom's memory while it is typed and while a sync runs
  (the minibuffer's text until it is emptied, the prompt's copy, the sync's copy); a
  Lisp hook on the minibuffer or `buffer-substring` during the prompt could read it
  (Lisp runs with the owner's rights, SEC-0062 4); another program of the owner can
  overwrite the item's secret (SEC-0062 2), which makes the sync fail or write the file
  under a passphrase of that program's, so a program that writes the owner's Keychain
  could get the bookmarks it can already read in the bookmark file. The bookmark file
  and the state file are plain (0600), as the bookmarks always were (F-34).

## SEC-0079 Links and files from other applications are untrusted input

- **Date:** 2026-11-17 (WV-0057)
- **Threat:** with edom the default browser, any program of the owner's (or a page in
  another browser, a mail, a document with a link) can make macOS send edom a URL or a
  file to open, with no key pressed in edom.
- **Rules** (`core/src/system_open.rs`):
  - **Schemes:** only `http:` and `https:` URLs (parsed by `url`, at most 64 KiB) open,
    in a page of the default profile through `browse_in_new_buffer`, so the network
    rules of every other page apply (`NetAccess::allows`). `javascript:`, `data:`,
    `file:`, `blob:`, other applications' schemes and anything that does not parse are
    refused, and the echo area says what was refused and why. Files come only as files
    (`odoc`, absolute paths), never as `file:` pages.
  - **Bursts:** more than 5 items within 10 s (counted across events: macOS sends one
    `GURL` per link) are not opened without the question "Other applications asked to
    open N pages and files at once. Open them? (yes or no)", asked once; what comes while
    it is open joins it. No, or the question dismissed: none opens. At most 1024 items
    wait; more are dropped and said.
  - **A prompt open:** nothing opens under it (an answer typed into a prompt must not go
    to a page that just appeared); what came waits and opens when the prompt is gone.
  - **Files** open as `find-file` opens them: reading a file runs nothing, and the
    workspace trust rules (SEC-0001 to SEC-0004) still apply.
- **Residual:** up to 5 pages every 10 s open without asking, each a request to a site
  the sender chose (as with any browser); a sender can make edom load a URL that leaks
  something in the URL itself, or fetch with the default profile's cookies (as with any
  browser). The queue in the shell is bounded (1024) but not rate limited.

## SEC-0080 Site data at rest: what the web keeps on disk, and in what form (WV-0059)

- **Date:** 2026-11-17
- **Context:** WV-0059 keeps the `default` profile's site data (local storage,
  IndexedDB, ...) between runs in a persistent WebKit store, sealed when edom quits. This
  is the at-rest table for everything of the web views', with the change.
- **At rest (edom not running):**

  | What | Where | Form | Since |
  |---|---|---|---|
  | Cookies of `default` | `<web dir>/default/cookies.jar` | AES-256-GCM, generation kept with the key | WV-0024, SEC-0065 |
  | Site data of `default` (local storage, IndexedDB, Cache Storage, service workers, HSTS, ITP, media key salts) | `<web dir>/default/site-data.sealed` | AES-256-GCM in 1 MiB segments (STREAM), a key per archive from the cookie key and a salt, generation kept with the key | WV-0059 |
  | The note that the live store is in use | `<web dir>/default/site-data.live` | plain path, HMAC-tagged with the key; only after an unclean exit | WV-0059 |
  | A refused archive or jar | `site-data.sealed.bad[.n]`, `cookies.jar.bad` | as it was (sealed) | WV-0059, WV-0026 |
  | The archives the last three seals replaced | `site-data.sealed.bak.1` to `.bak.3` | as the archive (sealed); restored only by the owner's `web-restore-site-data`, without the rollback check | WV-0071 |
  | HTTP cache of `default` | none (removed at quit) | | WV-0059 |
  | Everything of `private` | none (memory only) | | WV-0024, WV-0034 |
  | Extension storage of `default` (`storage.local`, its pages' IndexedDB) | under `~/Library/WebKit/<id>/` (WebKit's, WV-0037) | **plain**, unchanged by this | WV-0037 |
  | Key check, extensions, permissions, certificates | `<web dir>/` | plain, HMAC-tagged | SEC-0064, SEC-0066 |

- **While edom runs** (and after a crash, until the next start): `default`'s site data,
  its cookies (`Cookies/Cookies.binarycookies`, mode 0644, as WebKit makes it) and its
  HTTP cache are plain files in `~/Library/WebKit/<bundle id>/WebsiteDataStore/<uuid>/`
  (the directory and its parent 0700; `~/Library` 0700), excluded from Time Machine.
- **Threat model change.** Against another process of the owner's that reads files: at
  rest, site data is now protected as the jars are; while edom runs, `default`'s site data
  and cookies are readable from that directory, where before they were only in WebKit's
  memory. A crash leaves them readable until the next start seals them (no agent runs
  between runs). Against one that writes: it can change the live store while edom runs
  (as it could drive the pages through the owner's Lisp, SEC-0062 4); between runs a live
  directory without the sealed note is removed, not used, and the archive cannot be
  changed or replaced by an older one unnoticed. Against another local user and a stolen
  disk: unchanged (FileVault, `~/Library` 0700). The row "Another process of the same
  user" in the threat model (`docs/threat-model.md`) says so.
- **Residual:** the live directory's name is derived from the key, but WebKit's parent
  directory is fixed; a process watching it sees edom's store appear. edom sets nothing
  for Spotlight (whether it indexes `~/Library/WebKit` was not checked).

## SEC-0081 A guarded principal's code runs on a thread of its own, and what it raises is rebuilt under its guard

- **Date:** 2026-11-20
- **Context:** A review found that the runtime printed values a guarded package made
  outside its guard: a raised value with `~e` (`client.rkt`'s `error-text`, `main.rkt`'s
  load failures), a remote `eval`'s result with `~v`, a variable's value in
  `describe-variable`. A struct with `prop:custom-write` (or `prop:object-name`, a
  chaperoned accessor, a port) then ran the package's code with the owner's rights. While
  fixing it a second way out showed: `call-as-package` only parameterized the guard, so
  `(abort-current-continuation (default-continuation-prompt-tag) thunk)` ran `thunk` at
  the thread's first prompt, outside the `parameterize`, as the owner. A new thread does not
  help by itself: an abort to a thread's own first prompt also leaves the parameterization
  it was created with.
- **Decision:**
  - `call-as-package` runs a guarded principal's code on a new thread made under its
    guard, inside `call-with-parameterization` of the guarded parameterization and a
    prompt of its own for the default tag, whose handler calls an abort's thunk there,
    under the guard. Code already running as that principal, under its guard, calls on
    directly. A break of the caller goes on to the thread; a break that ends it is raised
    again in the caller. `#:custodian` makes the thread under a custodian (remote `eval`'s
    memory limit).
  - What the code raises is converted on that thread: an exception is rebuilt from its
    message (a string, which cannot run code), its marks and what the runtime tells kinds
    apart by (`exn:fail:edom`'s kind, contract, filesystem, read and syntax errors with
    their places, ...); any other value becomes an `exn:fail` whose message is the value as
    printed there. Front ends add converters: an Elisp signal or throw keeps its symbol or
    tag and its data, copied where it is not plain (`plain-value`).
  - Values returned are returned as they are; whoever prints or examines them does so in
    its own `call-as-package`: remote `eval` and `eval-region` print their values inside,
    `describe-variable` reads and prints a variable as the package that defined it, a hook
    function's name is asked of its package. A setting watcher runs as the package that set
    it (`principal-procedure`). `raised-text` prints only exceptions' messages and plain
    atoms.
- **Alternatives:** Printing with a fixed printer that ignores `prop:custom-write`
  (Racket has none for every case: chaperones, `object-name`, `exn-message` on a chaperoned
  exception); a sandbox (`racket/sandbox`'s evaluator runs in its own thread and namespace,
  but packages must share the runtime's registry and API).
- **Not covered:** values a package returns to owner code that then examines them outside
  a `call-as-package`: each such place must do what the ones above do. The guard is still
  Racket's, in one process with the owner's rights.
- **Tested:** `lisp/runtime/tests/package-test.rkt` (a raised printer, a chaperoned
  exception, an abort to the default prompt, a principal procedure, breaks both ways, plain
  values); `lisp/init/tests/remote-control-test.rkt` (a package's hook function printed by
  remote `eval`).

## SEC-0082 The runtime's own modules are protected from guarded code

- **Context:** Only `runtime/package.rkt` used `protect-out`. `<root>/lisp` is a collection
  root, so a guarded package (in `#lang racket/base`) could `(require runtime/unix-socket)`,
  which calls `socket` and `connect` through `ffi/unsafe` without asking the guard, and reach
  any socket the owner can (the terminal daemon's among them, SEC-0083). It could as well
  take `elisp-lite/core`'s cells, `runtime/client`'s connection, `init/eval`'s evaluator or
  the registries' sinks. A module name resolver of the runtime would not hold: the package
  can install its own resolver and name an already declared module by path.
- **Decision:** every export of `runtime/`, `elisp-lite/` and `init/` is protected, except
  `runtime/error.rkt` and the part of `runtime/api.rkt` that the control Lisp passes on as
  it is (buffers, nodes and elements, processes, buffers by name, `hook-functions`): those
  run in the caller's context through the backends, which the core holds to the command's
  class and the package's grants. Protection is the module system's: code under a
  guarded package's inspector cannot use a protected export however it names the module,
  and macros of the control Lisp that expand to protected bindings still work. The
  control Lisp takes elisp-lite's loader with the runtime's inspector. `unix-socket-connect`
  and `-listen` ask the current security guard first, as `racket/unix-socket` does.
- **Alternatives:** An allow-list of modules in the module name resolver (bypassable, as
  above; kept out); a separate process for packages (the honest fix, not done here).
- **Tested:** `lisp/runtime/tests/package-test.rkt` (requiring, `dynamic-require` and a
  resolver of its own for the socket module; the client, Elisp cells, the evaluator and
  the sinks; the control Lisp still open; a connect under the guard refused).

## SEC-0083 The terminal daemon needs a token as well as its user

- **Context:** `edom-ptyd` authenticated by uid alone, and `Create` runs any program. Code
  that can connect to its socket as the user but cannot run programs (a guarded package
  given a socket, a confused deputy) could run one there.
- **Decision:** at every start the daemon writes 32 random bytes in hex to `ptyd.token`
  (mode 0600) beside its socket, written whole. Protocol 3's hello carries it; the daemon
  answers only a hello of version 3 or later with that token, compared in constant time,
  and refuses older hellos (they cannot carry it). The client reads the token for every
  connection (a daemon started since has another). The `--stdio` and `--mux` relays read
  their machine's token and put it into the hello they carry, so a remote editor needs
  none: ssh already authenticated it. A new client still falls back to version 2 for an
  older daemon, which writes no token.
- **Not covered:** a process of the user that can read the token file, or run
  `edom-ptyd --stdio`, can still connect: that is the user's own power.
- **Tested:** `terminal/tests/ptyd.rs` (`a_hello_without_the_daemons_token_is_refused`, the
  stdio relay), `terminal/tests/remote.rs` (fallback to a version 2 daemon, a version 1
  client refused).

## SEC-0084 A guarded Elisp package's functions run as it, and it may not redefine others'

*Moot in the owner's runtime since SEC-0169 (step 1 of SEC-0168): no guarded code runs there. Still the in-process guard's work inside the sandbox, as defence in depth under Seatbelt.*

*Revised by SEC-0092: a guarded package may also set another guarded package's cell; only
the owner's and edom's are refused.*

- **Context:** Elisp has one obarray. A guarded Elisp package could `fset` or `defalias`
  any function cell, and edom's own Elisp (`lisp/examples/elisp-commands.rkt`) and the owner's
  call those functions unguarded.
- **Decision:** a closure compiled from a guarded package's Elisp is a principal
  procedure: whoever calls it, it runs as the package (SEC-0081's `call-as-package`, so
  under its guard). Each function cell records the guarded package that set it last;
  `fset`, `defalias`, `defun`, `defmacro`, `fmakunbound` and `autoload` from a guarded
  package are refused on a cell that is not empty or its own ("P may not redefine F, which
  the owner defined"). A lambda list it stores in a cell is compiled at once, as it. The
  owner and edom's own Lisp may redefine anything, and the cell is theirs again. A
  confined principal (remote control) may not define functions at all.
- **Not covered:** data in shared variables: a lambda *list* a package leaves in a
  variable and the owner's code `funcall`s is compiled as the caller. Calls into a
  package's functions from owner code cost a thread each (SEC-0081).
- **Tested:** `lisp/runtime/tests/package-test.rkt` (redefining the owner's function or
  `car` refused; the package's function and a lambda in its variable refused files when
  the owner calls them; redefining its own; the owner overriding).

## SEC-0085 The runtime ignores the user's Racket environment

- **Context:** The host started `racket` without `-U` and passed on every `PLT*` variable,
  with `PLTCOLLECTS` extended. A user-specific collection or link file, `PLTCOLLECTS`,
  `PLTADDONDIR` or `PLTCOMPILEDROOTS` could shadow `runtime/` or `control/`.
- **Decision:** the host removes every `PLT*` variable and starts `racket -U -S
  <root>/lisp lisp/runtime/main.rkt ...`: no user-specific paths (which also drops
  `PLTCOLLECTS`), the installation's collections, then edom's, given absolutely.
- **Tested:** `lisp-host/src/child.rs` (a real `racket` with a shadowing `PLTCOLLECTS`,
  `PLTADDONDIR` and `PLTUSERHOME` sees only the installation's and edom's collections),
  `lisp-host/tests/spawn.rs` (the command line and environment).

## SEC-0086 Keys typed as a security question appears do not answer it; remote control asks each time

- **Context:** A grant, trust, package-trust or remote-control question could be answered
  by keys the owner typed for what was on the screen before it appeared (`y e s RET` typed
  ahead). Remote control's `always` kept a grant for a client.
- **Decision:** a question only the owner answers (`Prompt::owner_only`) ignores keys for
  `QUESTION_DELAY` (500 ms) after it opens, timed by the editor's monotonic clock
  (`set_monotonic_clock` for tests); the echo area says why. The app sets the delay when it
  opens a window the owner sees (`set_question_delay`); headless runs type nothing ahead.
  The trust question is owner-only too. Remote control offers `no` and `yes` only; a
  command allowed `always` before stays allowed until `revoke-grant`.
- **Tested:** `core/tests/editor.rs`
  (`keys_typed_as_a_security_question_appears_do_not_answer_it`, with an injected clock),
  `tests/integration/tests/remote_control.rs` (the answers offered).

## SEC-0087 Downloads are quarantined, and their names cannot hide their type

- **Context:** Downloads got no `com.apple.quarantine`, so a downloaded application or
  script opened from the Finder skipped Gatekeeper's question. `clean_name` let Unicode
  format characters through: `invoice\u{202E}fdp.exe` shows as `invoiceexe.pdf`.
  `free_name` returned the first name after 10,000 taken ones, and the rename replaced it.
- **Decision:** the WebKit glue sets `com.apple.quarantine` (`0081;TIME;edom;`) on a
  finished download, and on a PDF that may be kept. The bidirectional controls and the
  other common Cf characters (zero widths, word joiner, BOM, tags) are dropped from
  download names in the core and the glue. After 10,000 taken names `free_name` makes one
  with the time in it, never one that exists.
- **Tested:** `webview/src/mac.rs` (`a_download_is_quarantined`, read back with
  `xattr`, no window), `webview/src/pdf.rs`, `core/src/web/download.rs` (bidi names, a full
  directory).

## SEC-0088 Remote control refuses commands that evaluate code, by property

- **Context:** Remote control's always-allowed set kept the evaluators out with a list of
  seven names; a new command that evaluates code would have been run.
- **Decision:** a native command says it evaluates code given to it
  (`Command::evaluates`), and the core marks the Lisp commands it hands code to
  (`Editor::mark_evaluates`: `control-eval`, remote control's own plumbing). Remote control
  refuses any command for which `command_evaluates` holds, run by name, by a key or by a
  prompt it accepted, whatever its class.
- **Not covered:** a Lisp command that evaluates text it reads itself is not marked unless
  the core hands it code; it runs as the package that defined it.
- **Tested:** `tests/integration/tests/remote_control.rs` (a `local` command declared as
  evaluating is refused).

## SEC-0089 The guard follows links; store modules load from the bytes that were checked

- **Decision:** a guarded package's file accesses are compared with every link resolved
  (as far as the path exists), and so are its directory, its grants and the
  installation's roots: a link in its directory to the owner's files is the owner's files.
  The resolution runs with the runtime's own guard. A module of a store package is read
  once; its digest is checked against the trusted one and those bytes are compiled, so a
  file changed between the check and the read is not loaded.
- **Tested:** `lisp/runtime/tests/package-test.rkt` (a link out of a package's
  directory), `lisp/runtime/tests/store-package-test.rkt`.

## SEC-0090 Guarded code gets a plumber of its own; what crosses out of it is copied

- **Date:** 2026-11-20 (second audit)
- **Context:** `call-guarded` set the guard, the inspector and the custodian but not
  `current-plumber`: a package's `plumber-add-flush!` callback joined the runtime's root
  plumber, which `exit` flushes, as the owner. Remote `eval` runs through the same call.
  `send-advice!` asked an advice procedure's `object-name` outside its package
  (`prop:object-name` is the package's code). `plain-value` returned a mutable vector, box,
  hash table or string by identity, so the package kept a handle on what the owner then
  read (an Elisp signal's data).
- **Decision:** `call-guarded` parameterizes `current-plumber` to a fresh plumber: nothing
  flushes it, so a flush callback of guarded code never runs, as the owner or at all (a
  package's file port it did not close is not flushed at exit). Advice names are asked as
  the package, as hook names were (SEC-0081). `plain-value` copies every mutable container
  and string (immutable ones whose parts are plain are still returned as they are).
- **Tested:** `lisp/runtime/tests/package-test.rkt` ("a package's flush callback never runs
  as the owner", plain values copied).

## SEC-0091 Native commands are checked for the principal they run for, at every depth

- **Date:** 2026-11-20 (second audit, its critical finding)
- **Context:** `run_command_for_invoke_as` checked only the class the asking Lisp command
  declared, and only for the command asked for: a guarded package declares its command
  `external` and may then run anything native with the owner's rights. A hook's or a
  timer's run was held to `external` whoever's function it was. `write-file`, `save-buffer`
  and `find-file` wrote and read any file; `terminal-run` ran its shell as the core's
  terminal feature; `evil-ex` is `local` and runs `:!cmd`, `:w FILE` and `:r FILE`; a native
  command a command runs in turn (`:w`, `M-x`, a prompt's action) was not checked at all;
  `exit-minibuffer` accepted any open prompt. `foreign_lisp_caller` counted only
  `use-package` packages, so a `--package` or `elisp-package` package set settings naming
  programs (decision 0101).
- **Decision:** (`core/src/principal.rs`)
  - **Principals.** The owner's Lisp is the init files' packages: the host says which
    (`Editor::set_owner_packages`); every other package, `(unknown)` included, is guarded,
    and so is remote control. The *acting principal* is the guarded package or remote
    control native commands run for now (`Editor::acting_principal`): set for the length of
    a `run-command` (`run_command_for_invoke_by`), a Lisp prompt's opening, and a prompt's
    action; remote control while it is served. The host tracks it per invoke (`Live`'s
    `principal`): a guarded package's command, and every command it runs in turn (an
    owner's Lisp command it runs acts for it too); the package a request names (the runtime
    says whose code runs: a hook's or a timer's function, guarded code inside another's
    command); a command remote control ran.
  - **Every native command that runs while a principal acts, at any depth, is checked**
    (`Editor::principal_may_run`, called from `run_with`): refused if it evaluates code
    (SEC-0088); a command that accepts the open prompt only if that principal opened it; a
    file command (`find-file`, `save-buffer`, `write-file`, `revert-buffer`, `:w`, `:e`,
    `:r`, `:up`) only where the owner granted the principal `file` (the owner is asked, as
    for the runtime's guard), its path resolved as the guard resolves it; `package-set`
    only for the package's own settings (programs stay the owner's); a command of its own
    (a minor mode it defined); otherwise only a command of an **allow-list**
    (`EDITS_ONLY`, and evil's motions and text objects as they are defined): editing,
    moving, selecting, searching, undo, case and fill, evil's states and operators, the
    prompt's input keys, `timer-start` and `timer-cancel` (SEC-0094), and the dispatchers
    whose dispatched commands are checked in turn (`execute-extended-command`, `evil-ex`).
    Yanks, pastes and copies are left out: the kill ring holds what came from the
    pasteboard. Remote control may run more with the owner's yes for the request, its
    `external` capability, or a command grant; at top level, a command off the list (not
    only an `external` one) is asked about, and `pure` ones run.
  - **Programs at the choke point.** While a principal acts, `ProcessAccess` carries it
    (`set_on_behalf`, kept by copies a worker takes): any program started then, by whichever
    core feature (the terminal's shell, `:!`, a build), needs that principal's process
    grant as well as the feature's list. Remote control's `processes` capability is such a
    grant.
  - **Prompts are their opener's.** A prompt records the principal that opened it (an
    owner-only question is the owner's); only that principal accepts it, and its action
    runs as that principal even when the owner's key accepted it.
  - **Classes inside a command.** A native command run inside one a Lisp command asked for
    is held to the Lisp command's class when it is `external`: an owner's `local` command
    cannot `:w` through `evil-ex`.
  - **Settings.** `foreign_lisp_caller` is the acting principal, or the package of the
    command that asks if it is not the owner's: every guarded package, not only use-package's.
- **Alternatives:** Marking each dangerous command (a deny-list, which a new command
  escapes); holding a principal to the class it declared (it declares what it likes);
  refusing guarded packages every native command (Elisp packages edit through native
  commands too).
- **Not covered:** a native command off the list that a guarded package needs (a window
  command, a mode of another package's) is refused, and nothing asks; an owner's Lisp
  command a guarded package runs runs its Racket code as the owner (it is the owner's code,
  the native commands it runs are checked); kills reach the kill ring and, by
  `clipboard-yanks-only`, the pasteboard, as the owner's do.
- **Tested:** `core/tests/principals.rs` (each family from a guarded package's command, its
  timer or hook, remote control and remote control's `eval`, refused, and the owner's
  code running it), `core/src/principal.rs`, `core/tests/use_package_keywords.rs`.

## SEC-0092 Elisp: what guarded code can reach of the owner's code is copied, owned, or refused

*Moot in the owner's runtime since SEC-0169 (step 1 of SEC-0168): no guarded code runs there. Still the in-process guard's work inside the sandbox, as defence in depth under Seatbelt.*

- **Date:** 2026-11-20 (second audit)
- **Context:** One obarray, mutable conses (`setcar` and `setcdr` change any pair). A builtin
  macro was the pair `(macro . proc)` in its cell, so `(setcdr (symbol-function 'when) ...)`
  changed what the owner's code expands to; `interactive-form` returned the live form
  `call-interactively` evaluates as the owner; a property (`compiler-macro`,
  `edom--advice-original`) or the property list itself could be changed under the owner's
  function; `load-path` and `features` were plain variables, so a package could make the
  owner's `require` load the package's file as the owner; `process-environment` was
  readable; a guarded package's macro used in the owner's code expanded into code compiled
  and run as the owner (`lisp/examples/elisp-commands.rkt` uses dash's). In Racket,
  `getenv` and `environment-variables-names` were unguarded, and the installation's GUI
  library (the clipboard) loads with the runtime's inspector.
- **Decision:**
  - **Macros are opaque** (`macro-cell`): a cell keeps a struct, and Elisp sees a fresh
    `(macro . f)` each time it asks; `fset` of such a pair stores a struct.
  - **Copies.** `symbol-function` (and `indirect-function`) give guarded code a copy of a
    cell's list structure unless the cell is its own; `interactive-form` is always a copy;
    `get`, `function-get` and `symbol-plist` give guarded code copies.
  - **Properties.** A guarded package may not `put` a property the runtime turns into code
    (`compiler-macro`, `pcase-macroexpander`, `cl-deftype-*`, the advice records,
    `custom-set`, `gv-*`, ...) on a symbol whose function the owner defined, nor
    `setplist` it; a function it puts is its own (a lambda list is compiled as it).
  - **Owner-only variables.** `load-path`, `features`, `exec-path`, `shell-file-name` and
    `file-name-handler-alist` guarded code reads as copies and may not set (with `setq`,
    `set`, a `let`, `defconst` or `makunbound`), except that it may add directories of its
    own to `load-path`; `process-environment` and `initial-environment` it may not read at
    all. `provide` still adds its features.
  - **Files of a package's directory load as the package** (`load-file!`): whoever loads a
    file that a guarded package's directory holds (the deepest such directory, links
    followed), it is loaded as that package, its definitions the package's.
  - **A guarded package's macro used elsewhere expands into the package's code:** the
    expansion is compiled with the package as the principal (a lambda in it is the
    package's) and runs as the package, under its guard (`compile-macro-call`, and
    `el-eval-toplevel` for a macro at the top of a form, which stays a top-level form).
    *Chosen over refusing*: an init file's `use-package` `#:config` and the owner's own
    code use packages' macros (`transient-define-prefix`, dash's anaphoric forms); refusing
    them breaks the common case, while running them as the package costs the owner's forms
    inside the macro call the package's rights (they run guarded) and a thread per run.
    Inside another guarded package's code the expansion is that package's code (it chose
    to use the macro).
  - **Cross-package redefinition.** A guarded package may set a function cell that is
    empty, its own or another guarded package's (Elisp packages advise and redefine each
    other's functions, `cl-defmethod` adds to another's generic; both run guarded, so
    nothing reaches the owner's rights), never one the owner or edom set.
  - **The environment.** Guarded code runs with `current-environment-variables` holding
    only `HOME`, `USER`, `LOGNAME`, `PATH`, `SHELL`, `TMPDIR`, `TERM`, `TZ`, `TZDIR`, `LANG`
    and the `LC_*` it needs: Racket's `getenv`, `environment-variables-names`, the control
    Lisp's `getenv` and Elisp's `getenv` see nothing else.
  - **GUI libraries.** A guarded package may not load `racket/gui`, `mred`, `framework`,
    `mrlib` and the like (they are declared with the runtime's inspector and reach the
    clipboard and the screen through the FFI without the guard). Verified: such a package
    reached `the-clipboard` (it failed only on a library outside the readable roots). Places
    were checked too: `dynamic-place` is a protected export, refused by the inspector.
- **Not covered:** mutable data the owner keeps in shared variables (a hook list, a keymap,
  an alist) can still be changed by guarded code with `setcar`, and a lambda *list* left
  there is compiled as whoever calls it (SEC-0084's residual); `macroexpand` returns data
  the caller then evaluates as itself; a GUI library the owner's code loaded first is
  declared already and not refused.
- **Tested:** `lisp/runtime/tests/elisp-guard-test.rkt` (each of the above).

## SEC-0093 A secret being typed is read by nobody

- **Date:** 2026-11-20 (second audit)
- **Decision:** a query that reads text (`buffer-substring`, `char-after`,
  `text-property`, `text`, `node`, `document`, the searches, `looking-at`,
  `looking-back`, `elements`) of a concealed buffer (`Prompt::secret`) is refused, for the
  Lisp and everyone; the prompt's own action is answered with the text and needs no query.
  Point and length stay answered (the bullets show them). Remote control's `buffer` query
  gives a concealed buffer's `text` as `null`, with `concealed` true.
- **Tested:** `core/tests/principals.rs` (`a_secret_being_typed_is_read_by_nobody`).

## SEC-0094 A timer runs its starter's own function; timers are bounded

- **Date:** 2026-11-20
- **Decision:** `timer-start` and `timer-cancel` run for a principal other than the owner
  only on a handler whose function is that principal's; a timer started before its handler
  subscribed is checked when due and dropped if the handler is another's. At most 1000
  timers; a repeating timer repeats at most every 10 ms.
- **Tested:** `core/tests/principals.rs`, `core/src/timers.rs`.

## SEC-0095 use-package asks before fetching what an untrusted manifest names; git apart

- **Date:** 2026-11-20 (second audit)
- **Context:** A package's manifest names its dependencies' sources. They were fetched as
  soon as the package was, before the owner was asked to trust anything: a manifest could
  make edom clone a repository of the owner's (`~/.password-store` is one) into the store,
  where the package can read it, or fetch over ssh with the owner's keys and agent. The
  store's git read the owner's global configuration (credential helpers, `insteadOf`,
  `core.sshCommand`) and inherited `GIT_*` from edom's environment.
- **Decision:**
  - What the manifest of a package not trusted yet names is fetched only after a question,
    owner-only, that lists each dependency and its source ("Package foo (not trusted yet)
    names packages to fetch: bar from SOURCE. Fetch them, to be asked whether to trust them
    all?"); then the trust question names them all as before. No, or leaving it: none is
    fetched and the package does not run, until edom quits. A dependency the owner's
    `package-recipes` names is the owner's and not asked about.
  - At most 32 dependencies per manifest and 8 levels between a package the owner declared
    and a dependency; more blocks the package, saying so. The content cap (files, bytes)
    is as before.
  - Every git the store runs has `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`, no
    `XDG_CONFIG_HOME` and none of edom's `GIT_*`; for a source a manifest named, also
    `GIT_SSH_COMMAND=false` and `protocol.ssh.allow=never`, `protocol.git.allow=never`.
- **Alternatives:** One question before anything is fetched, naming the dependencies and
  the grants (the owner's wish, 2026-11-20). Not done: the trust is in exact content, and a
  dependency's content is known only once it is fetched; one question would trust whatever
  the sources then serve. So two: whether to fetch, then whether to trust it all.
- **Tested:** `core/tests/use_package_keywords.rs` (the dependency tests ask first now).

## SEC-0096 Every redirect is checked as the first URL was

- **Date:** 2026-11-20
- **Decision:** the built-in renderer's fetcher follows no redirect (`redirects(0)`) and
  hands back its `Location` (`NetErrorKind::Redirect`); `NetAccess::fetch_as` checks each
  hop for the same principal, follows only to `http:` and `https:`, at most 8 times. A
  public page's stylesheet redirected to 127.0.0.1 is refused. SEC-0070's "a redirect of an
  allowed fetch is not checked again" no longer holds.
- **Tested:** `core/src/net.rs` (`every_redirect_is_checked_as_the_first_url_was`).

## SEC-0097 The editor's sockets: the owner's alone; what remote control logs

- **Date:** 2026-11-20
- **Decision:** a socket edom listens on is made mode 0600 after it is bound
  (`listen_socket`); the editor server (`edom-edit`) answers only a peer of the owner's uid,
  as remote control does. Remote control drops a client whose write has waited 30 s, or
  that has twice its pipeline limit of answers waiting. `*remote-control*` writes a
  request's kind and size, not its code, keys or arguments, and an `eval`'s error only by
  its kind.
- **Tested:** `tests/integration/tests/remote_control.rs` (the log).

## SEC-0098 The Lisp's searches cannot hold up input

- **Date:** 2026-11-20
- **Decision:** a regexp of a query (`search`, `looking-at`, `looking-back`) is at most 64
  KiB and compiles to at most 2 MiB (lazy DFA 4 MiB); more is refused as invalid. A
  backward search gives up after 100 ms (`search-too-long`). Copying the rope and the
  backward search's quadratic walk are the performance work's (another branch).
- **Tested:** `core/src/lisp_text.rs`.

## SEC-0099 PDFs of the web are read in edom's process, a budget at a time; out of process later

- **Date:** 2026-11-20
- **Context:** A PDF a page serves is parsed by PDFKit in edom's own process, with the
  owner's rights; its pages' text and each character's box were read a page at a time,
  however long the page, and PDFKit's objects were released only when the run loop drained.
- **Decision (built):** each page is read in an autorelease pool of its own, and a page's
  characters' boxes are found a budget (12 ms) at a time, resumed at the next poll; a page's
  text is cut at 2^20 characters.
- **Decision (design, not built): PDF parsing out of process.** A helper executable of the
  bundle (`edom-pdf`, signed with it, sandboxed with `sandbox_init` or an App Sandbox
  profile: no network, no file access but the one file descriptor it is handed) opens the
  PDF with PDFKit, and answers page count, outline, title, each page's text, character boxes
  and links, and renders pages to IOSurfaces or PNGs on request, over a pipe with a
  length-prefixed protocol and a deadline per request; edom draws what it renders instead
  of a `PDFView`. A crash or a hang of the helper fails the document, not edom. Costs: a
  renderer of its own instead of `PDFView` (selection, zoom, continuous layout), and the
  text search and selection edom has on top. Until then a malicious PDF's parsing bug is
  one in edom's process: the threat model says so.
- **Not verified:** the budget on a real PDF of a huge page (no window here).

## SEC-0100 A page's questions are bounded, and a hidden page asks none

- **Date:** 2026-11-20
- **Decision:** a question (alert, confirm, prompt, permission, upload) of a page no window
  shows is refused at once; a page has at most 3 questions waiting and asks at most 5 in 10
  s, more being refused without asking, with a message.
- **Tested:** `core/tests/web_ask.rs`.

## SEC-0101 Names that others choose are cleaned before edom shows them

- **Date:** 2026-11-20
- **Decision:** a page's title and a terminal program's title name buffers only without the
  format characters of SEC-0087 and control characters, at most 200 characters
  (`unicode::shown_name`). OSC 7's directory is at most 4096 bytes and its host a host name.
  A download's name is at most 240 bytes (cut at a character, its extension kept), and
  leading dots and spaces go (`. .profile`); the name is taken with `O_EXCL` before the file
  is moved onto it, so a file made there between the look and the move is not replaced. A
  PDF saved into a directory is named as a download is, and never over a file. A download
  still running when its view is destroyed is quarantined and removed.
- **Tested:** `core/src/unicode.rs`, `core/src/web/download.rs`.

## SEC-0102 A filter list includes only lists beside it

- **Date:** 2026-11-20
- **Decision:** an `!#include` name with `\`, `%`, `?` or `#` is refused, and the joined URL
  must have the list's origin and be in its directory or below.

## SEC-0103 Language servers: no way out of the project by encoding, and bounded input

- **Date:** 2026-11-20
- **Decision:** a URI whose decoded path has a `..` component (`%2F..%2F`) names no file
  (`path_of`), so a `WorkspaceEdit` cannot leave the server's root through it. A message's
  header lines are at most 8 KiB and 64. A poll handles at most 64 messages or 8 ms, and
  wakes the editor for the rest.

## SEC-0104 Remote control acts and does not read, unless the owner says so; `open` (API 4)

- **Date:** 2026-11-20
- **Context:** The owner wants agents (Claude Code) to drive edom through `edom-ctl`: do a
  task, then show him the result in a buffer. They need to act, not to read: API 3 let any
  program that can read the token read every buffer (`query buffer`), its names, the echo
  area, the prompts and the commands he runs (`subscribe`), and anything Lisp reaches
  (`eval`). An agent that reads what is open in edom (mail, notes, a page, a password
  manager's page) can send it on. Showing a file took `run find-file`, a file command that
  needs his yes each time (SEC-0091).
- **Decision:**
  - **A setting, `remote-control-reads`** (boolean, off). Off, the client acts only:
    - every `query` is refused with the new error kind `reads-off`, `buffers` too (buffer
      names are content), and `commands`, `settings` and the `describe-` ones (what is
      installed and set says what the owner uses);
    - `eval` is refused: its code reads any buffer and its value comes back, and an
      evaluation still running when reads are turned off is answered `reads-off`;
    - `subscribe` is refused whatever it names: every event carries content or the owner's
      activity (`buffer-changed` and `mode-line` name buffers, `message` and `prompt` are
      text, `command` tells which commands he runs and when, keystrokes among them); the
      subscriptions made while reads were on end when they are turned off; `unsubscribe`
      stays;
    - `run` and `keys` answer `{}`, not where the editor is (`buffer`, `point`, `message`,
      `prompt`); a command's or a key's failure is answered with its kind (when it looks
      like a kind: lowercase letters, digits and `-`, at most 40, else `error`) and a fixed
      message, since a command's own message may quote the buffer (`Search failed: ...`,
      a Lisp error). The log keeps the command's message for the owner. The core's own
      refusals (`not-allowed`, `busy`, `unknown-command`, `declined`, ...) are fixed text
      or quote only what the client sent, and stay;
    - `version` says `reads`, so a client knows which it has.
    On, the API is version 3's.
  - **The owner's alone.** Remote control's settings (its grants and `reads`) refuse a value
    whose origin is not the owner's (`SettingOrigin::Package`: the client, a guarded
    package), whatever carries it (`package-set`, `settings-list-set` after a yes, `setopt`
    in its `eval`). `run package-set "" remote-control-...` is refused `not-allowed` at once
    like `run package-set remote-control ...`, not asked about.
  - **`open`** (`{"path", "cwd", "line", "column"}`): the path absolute, or relative to an
    absolute `cwd` (`edom-ctl` sends its working directory), `..` resolved by name; read as
    `find-file` reads it (`Editor::visit_file`), made current in the selected window of
    the focused frame, at the line and column (1-based, clamped), and edom asked to come
    to the front (the request another launch makes, decision 0036). Allowed without asking,
    as a property of the method: `find-file` stays a file command that needs a yes. Answered
    `{}` or an error. Refused while a prompt is open (`busy`: the buffer it was opened from
    stays, as for another launch's files) or a question only the owner answers. Logged with
    its path (what the owner looks for; a path, not text the client types for him).
    - **What a visit would start waits for the owner** (round-3 audit H2; the first
      version ran the visit as his `C-x C-f`, which started a trusted project's language
      server, whose build scripts and proc macros the client may have written: project
      code with his rights, outside the client's sandbox, no grant asked). A buffer `open`
      made is *held* (`Editor::remote_control_holds`, `Ed::remote_control_holds` for
      packages) until the owner runs a command (outermost, not for remote control, a
      principal or the Lisp) with it current: its `find-file-hook` does not run (deferred,
      run then as his), the language client does not attach it (not marked unserved, so
      it attaches after his command), direnv's post-command load skips it, and it is not a
      recent file yet. As a backstop for what does not ask, from the `open` until the
      owner's next command anywhere every program that runs a project's code
      (`ProcessCommand::runs_code_from`) is refused at the choke point, in every copy of
      it (`ProcessAccess::set_code_held`), whatever starts it. A buffer that visited the
      file already is his and is only shown. Chosen over running the visit as the principal
      (every program then needs remote control's process grant): a refused start leaves the
      language client's buffer unserved for good, and the owner who then works in the file
      would have no server; deferring gives him what his own `C-x C-f` gives, once he acts.
    - **A directory** opens as `find-file` opens one (dired): a listing shown to the owner
      reveals nothing to the client, and "open the output directory" is a task's result too.
    - **A missing file is refused** (`file-error`, no buffer made), not visited as a new
      buffer as `find-file` would: a client shows what it made, a wrong path should fail
      where the client sees it, and an empty buffer the owner might save is a file made
      where the client chose.
    - **Anything else** (a FIFO, a device, a socket) is refused before it is read, as
      visiting refuses it.
    - **One message for every failure** but `busy` (audit M4): `file-error`, the same words
      naming the client's path; why (not there, a FIFO, too large, not UTF-8 at byte N, what
      dired said) is the file's, and stays in the log.
    - The column is added with `saturating_add`, clamped to the line.
  - **Kills stay off the pasteboard** (audit H3). While a command runs for remote control
    (`set_remote_control_serving`), every kill-ring entry it adds, and the newest if it
    made it longer, is `KillHow::Remote`: kept in the kill ring, never written to the
    pasteboard (`clipboard_write`), which any process of the user's reads with `pbpaste`.
    An owner's kill that makes such an entry longer keeps it remote control's.
  - **No typing into a prompt it did not open** (audit M3). `run`, `keys` and `eval` are
    refused `busy` while a prompt is open that the request's own keys did not open (the
    owner's `M-x`, a `:` command line, a file name), not only an owner-only question: what
    a client typed there one `RET` of his would accept. A prompt its own keys opened it
    still types into and accepts.
  - **The methods are the owner's to scope** (audit M5): `remote-control-methods` (all, by
    default) lists what the server answers of `open`, `run`, `keys`, `query`, `eval`,
    `subscribe` (`version`, `cancel`, `unsubscribe` always); another is `not-allowed`.
    `'(open)` makes a client one that only shows files, whatever it sends: Claude Code's
    `deny` patterns are not a boundary (`edom-ctl --json run` does not match
    `Bash(edom-ctl run:*)`). `version` says `allowed`. Set only by the owner, as the other
    remote-control settings.
  - **API 4**: refusing what was answered changes the methods' meaning. A client of 1 to 3
    is answered as before while reads are on.
- **Alternatives:** a separate read grant per query (finer, but every query reads the
  owner's state, so one switch says it); refusing `run` and `keys` too (an agent needs to
  act); answering `run` and `keys` with nothing, not even failure kinds (the agent could not
  tell that its action failed); creating missing files as `find-file` does (the reasons
  above); visiting as the principal (above); an open-only token instead of
  `remote-control-methods` (two tokens to keep private and rotate for one choice).
- **Not covered:**
  - **Outcomes are a side channel.** Whether a command succeeds can depend on the buffer:
    `run search-forward X` succeeds only if X is there, `forward-char` fails at the end. A
    client that wants to can learn a buffer's text by probing, a bit at a time. Reads off
    stops reading, not inference; a client held to `'(open)` by `remote-control-methods`
    has no commands to probe with.
  - **Undo** (audit, low). A client's `undo` undoes the buffer's newest change, which may be
    the owner's: the one undo log does not keep whose each change was. Documented, not
    refused: telling them apart needs the log to record the principal, and the owner
    undoes the undo.
  - A Lisp command a client ran that goes on in the background kills, after the serving
    window, as the owner: such kills may reach the pasteboard.
  - The held window ends at the owner's next command anywhere; a buffer it opened that he
    has not been in stays held (its server waits) until he runs a command in it.
  - Reading the file is not yet proof against a FIFO swapped in between the look and the
    read (audit M6, `RealFs::read`, another change).
  - Whether a command exists (`unknown-command`), and that a prompt or a question is open
    (`busy`), are told.
  - `open` says whether a path is a file it can visit, which a process of the user's can
    find out itself.
- **Tested:** `tests/integration/tests/remote_control.rs`
  (`actions_only_by_default_nothing_is_read_back`, `the_client_cannot_turn_reads_on`,
  `open_shows_a_file_at_its_line_without_asking`,
  `an_opened_file_starts_nothing_until_the_owner_acts`,
  `what_a_client_kills_stays_off_the_pasteboard`,
  `a_client_does_not_type_into_the_owners_prompt`, `the_owner_scopes_the_methods`,
  `open_says_one_thing_whatever_failed`; the API 3 tests with reads on),
  `shell/tests/ctl.rs` (`edom-ctl open FILE:LINE:COL` and `+LINE FILE`, a refused query),
  `core/src/remote_control.rs` and `shell/src/bin/edom-ctl.rs` (parsing).
## SEC-0105 A guarded package's lambda lists, and the hook entries it adds, run as it

*Moot in the owner's runtime since SEC-0169 (step 1 of SEC-0168): no guarded code runs there. Still the in-process guard's work inside the sandbox, as defence in depth under Seatbelt.*

- **Date:** 2026-11-20
- **Context:** the round-3 audit (H1). A lambda list is data until it is called, and
  `resolve-function` compiles it as the caller and caches it: a `'(lambda ...)` a guarded
  Elisp package put in a hook (`after-change-functions`, `first-change-hook`, a mode hook,
  `after-load-functions`), a variable (`region-extract-function`), a list, a property
  (`thing-at-point`'s providers) or a value it returned ran as the owner when the owner's
  code called it. So did a form given to `eval-after-load`, and an owner's function a
  guarded package added to a hook, called with the hook's arguments (`delete-file` in
  `after-load-functions`).
- **Decision** (`lisp/elisp-lite/core.rkt`, `data.rkt`, `lib/hooks.el`):
  - **Claimed lambda lists.** What guarded code writes (every variable write, `let` of a
    special variable and `set-default` go through `check-owner-write!`; `setcar`, `setcdr`
    and every list function built on them; `aset`; `puthash`; `put`) and what its functions
    return to code of another principal (a result checker on the package's thread,
    `add-result-checker!` in `runtime/package.rkt`) is looked through, and each lambda list
    in it no one has compiled yet is claimed: `lambda-cache` (now ephemeron-keyed) gets a
    procedure that compiles it as the package on its first call and runs it as the package.
    Pairs and vectors looked through are remembered weakly, so pushing onto a long list
    costs a step; a value of more than a million parts is looked through so far.
  - **Changed lambda lists.** A pair guarded code changes in place is remembered with the
    package; a lambda list one of whose pairs it changed (its body edited through a list it
    reached) is compiled as that package, and one it heads is claimed again.
  - **`eval-after-load`'s form** given by a guarded package runs as it.
  - **Hook entries.** `add-hook` records which guarded package added a symbol
    (`edom--hook-entry-added`); `run-hooks` and `run-hook-with-args` (and `-until-success`,
    `-until-failure`) call it as that package. The owner adding it again, or anyone
    removing it, forgets the record. `run-hook-wrapped` hands its function the symbol
    itself, as Emacs does.
  - **Reserved names.** A guarded package may not define `read-passwd`, `password-read`
    and its kin, or `auth-source-*`, while edom leaves them out (unsupported.rkt): the
    owner's code hands them secrets. `trusted-content` and `untrusted-content` are the
    owner's to set (SEC-0092's `copy`).
- **Limits:** a symbol a guarded package puts in a variable that holds a function, rather
  than a hook (`(setq region-extract-function 'delete-file)`), still runs as whoever defined
  the function: the function is the owner's. An owner's quoted lambda list that a guarded
  package copies into a value it writes, before anyone ran it, runs as the package (less
  authority, not more).
- **Alternatives:** tagging every pair a guarded package conses (on the hot path of all
  code); copying hook values for guarded readers (breaks `remove-hook`'s identity and
  packages that look at hooks).
- **Tested:** `lisp/runtime/tests/elisp-lambda-guard-test.rkt` (after-change-functions, a
  mode hook, after-load-functions, `eval-after-load`, a symbol in a hook, a variable, a
  list, a hash table, a property, a returned value, an owner's lambda edited; read-passwd,
  auth-source, trusted-content), failing before the change.

## SEC-0106 A guarded package's faces are its own and cannot hide text

- **Date:** 2026-11-20
- **Context:** the round-3 audit (M1): `define-face` from the control Lisp had no principal
  check: a guarded package could define again another's face, and draw text in the
  background's colour.
- **Decision** (`lisp/runtime/api.rkt`, `register-face!`): each face records the package
  that defined it (`face-owners`). A guarded package may not define a face the owner or
  another package defined; its `#rrggbb` colours must stand out by 3:1 (WCAG's contrast)
  from a light and a dark theme's background (white, black) or from each other, and a
  background alone from a light and a dark theme's text; a theme's colour by name passes.
  At most 512 faces a package, names of at most 128 characters and documentation of at most
  4096.
- **Limits:** the core's own faces (`mode-line-error`, the syntax faces) are not in the
  runtime's table; a guarded control-Lisp package that names one replaces it for the run.
  Telling the core who defines a face needs a field in protocol 19's `define-face`. Elisp's
  `defface` does not reach the registry at all yet (prelude.el).
- **Tested:** `lisp/runtime/tests/face-guard-test.rkt`.

## SEC-0107 A prompt for a secret has no input method

- **Date:** 2026-11-20
- **Context:** the round-3 audit (M2): a secret prompt inherited the input method of the
  buffer it was opened from, so the password typed was not the keys typed, and the input
  method's pending keys were shown.
- **Decision:** a concealed prompt starts with no input method and nothing pending, and
  `activate_input_method` refuses one in a concealed buffer (`C-\` there says so). The
  buffer it was opened from keeps its own.
- **Not done:** passing keys straight to a web page's focused password field, past the
  input method (the web view's side).
- **Tested:** `core/tests/input_method.rs`.

## SEC-0108 A Lisp runtime confined by Seatbelt: the spike, and go for the sandbox process

- **Date:** 2026-11-20
- **Context:** guarded packages and remote eval share the owner's Racket process under an
  in-process guard (SEC-0070 on), which SECURITY.md calls best-effort: an escape of the
  guard is the owner's rights. The owner approved the design's answer (a separate Racket
  process confined by macOS Seatbelt for guarded packages, another for remote eval), whose
  step 1 is a spike: does Racket CS boot and run under a deny-by-default profile, what does
  it cost, and does the profile hold when the in-process guard is switched off.
- **Decision** (the spike; the app does not use it yet):
  - **The profile** (`lisp-host/sandbox/runtime.sb`), applied by `/usr/bin/sandbox-exec -p`
    at exec, no `unsafe`. Deny by default. Read the Racket installation and the libraries
    `racket` links, found from its Mach-O load commands (`LIB_<n>`, read and map
    executable; for Nix, the racket store path and ncurses, zlib, lz4, gettext and libiconv,
    not all of `/nix/store`); `<root>/lisp` with its compiled files and the directories it
    is given, such as the package store's (`READ_<n>`); `/System/Library`, the dyld
    cryptex, `/usr/lib`, `/`, the time zones, `/dev/urandom`, `/dev/random`; metadata of any
    file. Write only its data directory and its temporary directory (`TMPDIR`), and
    `/dev/null`. Exec `racket` only; no fork. `dynamic-code-generation` (Chez's MAP_JIT) and
    `sysctl-read` of `hw.*`, `machdep.*` and a dozen named `kern.*` values, which Racket
    and libSystem need to start. No network of any kind, no Mach lookups, no IOKit, no
    POSIX shared memory, signals and process information for itself only. Paths are `-D`
    parameters, never spliced into the text; the generated rules name only parameters.
  - **`(deny default)` is not enough for process information.** The escape suite found that
    `sysctl kern.procargs2` of the parent (its arguments and its whole environment) was
    allowed under `(deny default)`; so were `proc_pidpath` and `proc_listallpids`. The
    profile denies `process-info*` explicitly and allows it back for `(target self)`.
  - **The transport** is a socket pair: the host keeps one end and passes the other as the
    child's stdin (`Stdio::from(OwnedFd)`, safe std), and the runtime adopts it
    (`--socket-fd 0`, `unix-socket-adopt`). No socket path, so the profile denies Unix
    sockets too: the terminal daemon's socket, edom's own, an agent's (decision E10).
  - **The environment** is cleared to SEC-0092's list, `TMPDIR` the sandbox's, `EDOM_ROOT`.
  - **The escape suite** (`tests/integration/tests/sandbox.rs`): plain Racket under the
    root security guard, so the runtime's guard plays no part
    (`fixtures/sandbox/escape.rkt`), started by the same `sandbox::command` the host uses.
    Every attempt runs unsandboxed first and must succeed there, then sandboxed and must
    fail: reading a fake `~/.ssh/id_ed25519` under a temporary HOME, a file outside the
    allowed directories (EPERM); writing outside the data directory or into the package
    store (EPERM, nothing created); TCP to a listener of the test's on 127.0.0.1 and to
    1.1.1.1:443 (EPERM, which needs no network: no route would be another errno); a Unix
    socket standing in for ptyd, in the sandbox's own data directory (EPERM, never
    accepted); `subprocess /bin/sh` and `fork` (EPERM); `bootstrap_look_up` of
    `com.apple.pasteboard.1` (kern_return 1100, not privileged) and so a named pasteboard
    through AppKit (none); SIGWINCH to the parent (EPERM); the parent's environment,
    program path and the process list (EPERM). The positive side: a sandboxed session
    boots, completes the handshake and runs a guarded package's command from a key; and an
    unguarded command of an init file in that runtime, as the host starts it, reads the
    fake key unsandboxed and is refused sandboxed. The tests skip with the kind `sandbox`
    where sandbox-exec is missing; `just test-tools` requires it.
  - **Numbers** (docs/design/measurements.md, 2026-11-20): boot to `ready` 345 ms today
    against 373 ms sandboxed (medians of 5; 10 ms of it is `sandbox-exec`), the same idle
    RSS (143.5 MiB), the same round trip for a guarded stub command (0.16 ms p50, dev
    build). Racket CS 9.3 runs under the profile on Apple Silicon; a hardened-runtime racket
    needs the `allow-jit` entitlement besides.
- **Go for steps 2 and on**, in the design's order: the multi-runtime host with a router
  (one runtime first, N=1), remote eval moving first, core-brokered files and network for
  guarded principals, then the package sandbox process. Nothing in the spike argues against
  it: the profile holds with the guard off, costs 30 ms of start and nothing per call, and
  needs no `unsafe` and no dependency.
- **Limits and open:** `sandbox-exec` is deprecated (still present and working on macOS
  27.0.1); the fallback is the design's App Sandbox XPC helper. The metadata of any file is
  readable (names and sizes, not contents: `file-exists?` on `~/.ssh/id_ed25519` answers).
  `sysctl` names were found by trial, and a Racket or macOS update may need another
  (the runtime then fails to start, loudly, rather than running unconfined). The Mach-O
  reader handles thin 64-bit images; a universal racket would be allowed only its
  installation directory and fail to start. Denials are not in the unified log for
  `sandbox-exec` profiles here, so the profile was built by bisecting. Inside one sandbox,
  packages still share a process (the design's union-of-grants residual). Nothing here
  changes what the app runs today.
- **Alternatives:** `sandbox_init` in `pre_exec` (unsafe in lisp-host, and not
  async-signal-safe); keeping the socket path and allowing exactly it in the profile
  (works, but a path is something to race and the rule would be the profile's only network
  allowance); a dependency to pass descriptor 3 (`command-fds`), or the glue module in
  `terminal/` (wrong crate: lisp-host would depend on the terminal); allowing all of
  `/nix/store` (simpler, but the store can hold the owner's generated configuration).
- **Tested:** `tests/integration/tests/sandbox.rs` (11 tests, the measurement ignored),
  `lisp-host/src/sandbox.rs`'s unit tests.

## SEC-0109 Files sealed from the start never open untagged; the trust file is sealed

- **Date:** 2026-11-21
- **Context:** the specification (spec/security/grants-trust.md D1, D2; spec/core/session.md
  D3, D5). `FileSeal::open_new` defaulted to `open`, and the app's seal did not override
  it, so before edom first wrote the grants file or the init file's digest a plain file
  planted by another process of the owner's user was taken (the vault accepts an untagged
  web file of an older build until the first sealed write). The test seal refused every
  untagged file, so the test did not see it. The trust file was plain (0600), although
  SECURITY.md and guide 07 called it sealed, and could be written over after it failed to
  read, with no backup.
- **Decision:**
  - `FileSeal::open_new` has no default; the app's seal opens with
    `Vault::open_new_file`, which refuses a file with no tag whatever was written before.
    The core tests' seal takes untagged files for `open` and never for `open_new`, as the
    vault does in a run that wrote nothing.
  - The trust file is sealed with the cookie key like the grants (purpose
    `trusted-directories`). The shell tells the editor at once that it will be named
    (`wait_for_trust_file`) and names it after the web host has said whether the seal comes;
    it is read once the seal is in. Until then nothing saved is trusted, no question about
    trust (or anything else) is asked, and `untrust-directory` is refused; what asked
    meanwhile starts when the file is read (`TrustChanged`), and a question for a directory
    the file trusts is dropped unasked.
  - **Migration:** a trust file with no tag is taken with `open`, so only while no sealed
    trust file was ever written: the owner's file of an older build. It is sealed at once,
    and the echo area names its directories ("... were kept plain by an older edom and are
    sealed now; check that each is yours"). The owner's trusted directories are kept. A
    first start with no file writes a sealed empty one, so the window in which a plain file
    is taken closes on the first start of this build either way.
  - A trust file that does not open (tag wrong, older copy, untagged after a sealed write,
    unreadable) trusts nothing, is said, and is moved aside (`trust.broken-SECONDS`); one
    that cannot be moved is not written over this run. With the key refused it is left as it
    is and nothing is written. Writes keep backups (FILES-0017), as the grants' do.
- **Alternatives:** keep the trust file plain and correct the documents (a process of the
  owner's user could then add a trusted directory and have rust-analyzer run its build
  scripts unasked); seal it inside the grants file (one file, but a different format and
  reader for each, and a migration of two files); read it plain at start and check it once
  the seal comes (what the packages started meanwhile would already have run).
- **Tested:** `webview/src/jar.rs::a_file_sealed_from_the_start_is_never_taken_without_a_tag`,
  `shell/src/cookies.rs::the_apps_seal_refuses_a_planted_file_sealed_from_the_start`,
  `core/tests/grants.rs::a_grants_file_that_edom_did_not_seal_is_not_used`,
  `::a_change_to_the_init_file_is_said_once_the_seal_is_in`,
  `core/tests/trust.rs::the_trust_file_is_sealed_and_a_plain_one_is_taken_only_once`.

## SEC-0110 A guarded package's programs run in the owner's environment

- **Date:** 2026-11-21
- **Context:** spec/security/broker.md D1. `process-start` carried an environment the
  package chose, passed as it was to the choke point; the grant and the owner's question
  name only the program. A package granted `cat` could set `PATH` to a directory its guard
  lets it write and run a `cat` of its own, or set `DYLD_INSERT_LIBRARIES`, `GIT_CONFIG_*`,
  `HOME` and the like for the granted program.
- **Decision:** `Editor::start_process` refuses (`Denied`, `process-denied` on the wire,
  nothing asked) a command of a guarded Lisp principal (not the owner's package:
  fetched, guarded, remote control's `eval`) that sets or unsets any variable but `LANG`,
  `LC_ALL`, `LC_[A-Z_]+`, `TERM`, `TZ`, `COLUMNS`, `LINES` and `NO_COLOR`
  (`process::guarded_may_set`). Its program therefore runs in the owner's environment and is
  looked up on the owner's `PATH`, with a trusted project's direnv changes as for any child
  (broker R13, R14), never on one the package chose. The owner's packages and native code set
  what they like.
- **Alternatives:** an allow-list per grant (`(process "git" #:env ("GIT_DIR"))`): more
  precise, but a new grant syntax, file format and question for a case no package needs yet;
  a deny-list (`PATH`, `DYLD_*`, `LD_*`, `*_PRELOAD`, `GIT_*`, ...): every program has
  variables of its own that name code (`PYTHONPATH`, `CURL_HOME`, `PERL5OPT`), so a list of
  what is harmful is never complete; resolving the program to an absolute path before the
  check (changes what the grant names).
- **Tested:** `core/tests/grants.rs::a_guarded_package_runs_its_programs_in_the_owners_environment`.

## SEC-0111 The edit server wants a token, and holds what it opens as remote control's `open`

- **Date:** 2026-11-21
- **Context:** spec/platform/remote-control.md D4. The edit server (`edom-edit`, another
  launch's forwarded files) had no token, so any process of the owner's uid could reach
  it, whether remote control was on, off or limited; and what it opened ran
  `find-file-hook` (a forwarded file, through `open_file`) or let the language client
  attach after the next command (a program's file to edit): the round-3 audit's H2, which
  SEC-0104 closed for remote control's `open` only.
- **Decision:**
  - **Token.** Each start of the server makes a token of 32 random bytes (hex) and writes it
    to `edit.token` beside the socket (0600, `O_EXCL` after removing an old one, as
    `ctl.token`). Every request line carries `"token"`, compared in constant time; without
    it, or with another, the answer is `refused: no token, or not this edom's` and nothing
    is done. edom's terminals get it as `EDOM_EDIT_TOKEN`. `edom-edit` sends the token of
    the file beside the socket when that is a plain file only the user may read (a shell
    in `edom-ptyd` outlives the edom that started it, and its `EDOM_EDIT_TOKEN` is then an
    older one), else `EDOM_EDIT_TOKEN`; another launch (`forward_to_running`) reads the
    file, refusing a link or a file others may read.
  - **Hold.** A forwarded file and a program's file to edit are visited as remote
    control's `open` visits (`Editor::visit_held`): a buffer the visit makes is held (its
    `find-file-hook`, the language client and direnv wait), and code is held from before
    the visit until the owner's next command (spec/platform/remote-control.md R48, R49).
    Once he acts in the buffer it is his, as if he had opened it.
  - **Not decided otherwise:** the buffers are not simply the owner's. He ran the program
    in his terminal, but the token is readable by any process of his uid (as `ctl.token`
    is), so the server is reached by exactly what reaches remote control, and holds as it
    does. Holding costs one command: he types in a commit message anyway.
- **Alternatives:** the token in the environment only (a shell that outlived edom could not
  reach the next one; ptyd keeps shells across restarts); trusting the buffers as the
  owner's (would leave the H2 path open to any process of his uid that reads the token);
  turning the server off with remote control (forwarded launches are how a second `edom`
  hands over its files, decision 0036).
- **Tested:** `core/tests/edit_server.rs::a_request_without_the_token_is_refused`,
  `::what_the_edit_server_opens_is_held_until_the_owner_acts`,
  `::terminals_are_given_the_client_as_editor` (`EDOM_EDIT_TOKEN`),
  `shell/tests/edit.rs::the_client_sends_the_token_from_beside_the_socket_or_its_terminal`.

## SEC-0112 What `once` lasts

- **Date:** 2026-11-21
- **Context:** spec/security/grants-trust.md D3, D4. The grant question offers `once`,
  annotated "allow it the next time it asks". For a program it was one start (the choke
  point takes it); for a guarded package's native file command (`find-file`,
  `save-buffer`, ...) it lasted until edom quit, because the check looked at the grant
  without taking it; the guide said "until edom quits" for a program.
- **Decision:** `once` is one use where edom can count one:
  - a `process` grant: one start (as before);
  - a `file` grant, for a native file command run for a guarded principal: one run of one
    command (principals R19 takes the grant);
  - a `net` or `file` grant the runtime's guard enforces (Racket's own file and network
    access): until that runtime restarts (SEC-0070). One Racket open is several checks of
    the guard (existence, the link check, the open), so one "use" cannot be counted there
    without asking again in the middle of one call; this stays as SEC-0070 has it.
  The guide says "this one start" for its program example.
- **Tested:** `core/tests/principals.rs::a_once_file_grant_is_one_command_run`,
  `core/tests/grants.rs::once_is_one_start_and_no_is_not_asked_again`.

## SEC-0113 The relays of `edom-ptyd` carry the token for whoever runs them

- **Date:** 2026-11-21
- **Context:** spec/platform/terminals.md D12, D1. `edom-ptyd --stdio` and `--mux` read
  the daemon's token from their directory and put it in the hello of any client they
  relay, so whoever can run a relay reaches the daemon without reading the token. The
  comments of `PROTOCOL_VERSION` and `OLDEST_VERSION`, and TERM-0034, still said a daemon
  answers versions 1 and 2.
- **Decision:** the relays keep injecting the token: running a relay is equivalent to
  reading it. A relay runs as the user (on this Mac, or on a remote host over the user's
  ssh) and reads `ptyd.token` with the user's rights; anything that can start it as the
  user can read the token itself (`cat`), or run any program it likes (the daemon's
  `Create` is no more than that). Requiring the client's own token through the relay would
  make a remote host's daemon reachable only with a token copied off that host, which the
  editor gets by running a program there as the user anyway. The one principal that can
  run a granted program but cannot read files or connect to sockets is a guarded package
  (its guard and the sandbox refuse both); for it a grant of `edom-ptyd` would be the
  daemon's whole power under the words "wants to run edom-ptyd". So a guarded principal
  never runs `edom-ptyd` or `edom-ctl`, by name or by path, granted or not, and nothing is
  asked (`process::guarded_program`, `Denied`). A grant of `sh`, `env` or an interpreter is
  as strong and stays the owner's to give (grants-trust §7).
  The comments now say a daemon answers only version 3 and `OLDEST_VERSION` is the
  client's floor; TERM-0034 says it is superseded there.
- **Tested:** `core/tests/grants.rs::a_guarded_package_never_runs_edoms_own_relays`,
  `terminal/tests/ptyd.rs::the_stdio_relay_carries_a_connection`,
  `terminal/tests/remote.rs::a_client_of_version_1_is_refused`.

## SEC-0114 A terminal program cannot use the clipboard (OSC 52), and is not told so

- **Date:** 2026-11-21
- **Context:** spec/platform/terminals.md D4. OSC 52 is not handled: libghostty-vt is given
  no clipboard callback, so a program's clipboard write goes nowhere and a read is not
  answered. No decision recorded that, and no test checked it.
- **Decision:** kept as it is, and recorded: a program in a terminal (one over ssh from
  another host among them) neither writes the owner's clipboard nor the kill ring, and never
  reads them. Nothing is said in the echo area: noticing OSC 52 would mean scanning every
  byte a program writes for it, beside the library's own parser, for a message about
  something that is refused anyway. A program that wants text copied prints it, and the
  owner copies it from the terminal's buffer. The test feeds a write and two reads and
  checks that nothing answers and nothing shows, so a libghostty that starts handling OSC 52
  without a callback is caught.
- **Alternatives:** a message once per terminal (a second parser for one escape); allowing
  writes after a question (a program could put a command in the clipboard for the next
  paste; worth a design of its own if the owner wants `tmux`-style copying from remote
  hosts).
- **Tested:** `terminal/tests/state.rs::clipboard_requests_of_a_program_are_ignored`.

## SEC-0115 A secret file is not auto-saved; `.envrc` is a secret

- **Date:** 2026-11-21
- **Context:** spec/core/files.md D6, spec/core/transactions.md D8. Undo histories are never
  kept for secret files (SEC-0007), but auto-save (FILES-0018) wrote a modified `.env` or
  key file to `DATA/auto-save/` like any other; and the `.env*` rule makes `.envrc` a secret
  without saying so.
- **Decision:** one rule for both: a file `undo_history_denied` names (by name, extension or
  place, as visited or with links resolved) is never auto-saved either; its text is kept
  nowhere but in its own file. `.envrc` stays a secret: it is a shell script, but direnv's
  users put `export TOKEN=...` in it, and keeping no undo history or auto-save of it costs
  little. Recovering such a buffer after a crash is therefore not offered.
- **Alternatives:** auto-saving secrets encrypted (a key and its handling for little gain);
  taking `.envrc` out of the rule (its tokens would land in undo histories and auto-saves).
- **Tested:** `core/tests/data_safety.rs::a_secret_file_is_not_auto_saved`,
  `core/src/undo_history.rs::secret_tests::secrets_are_known_by_name_extension_and_place`.

## SEC-0116 Secrets: an allow-list of queries, no kills, nothing read through an ancestor

- **Date:** 2026-11-21
- **Context:** spec/core/tree.md D5, spec/core/text.md D20, spec/input/emacs-editing.md R90,
  spec/input/minibuffer.md R86. The concealed minibuffer (a `read-passwd` prompt) was
  protected by a list of the queries refused on it; `(text 0)` projected its input, and
  `C-k`, `C-w` and `M-w` in it put the password on the kill ring and the pasteboard.
- **Decision:** the queries answered on a concealed buffer are listed (point, lengths,
  positions, settings, modes); every other is refused, a query added later included. A
  tree query (`text`, `node`, `element-by-id`, `elements`) is refused when its subtree holds
  the concealed buffer, wherever it is asked from. A kill or copy in a concealed buffer
  deletes (a kill) and stores nothing; `M-w` says "A secret is not copied".
- **Alternatives:** projecting the secret as stars in `(text 0)` (a length leaks either
  way, and a caller would read the stars as text); keeping kills in the kill ring but off
  the pasteboard (a later yank by the owner into another buffer would still reveal it).
- **Tested:** `core/tests/principals.rs::a_secret_being_typed_is_not_read_through_an_ancestor`,
  `::only_the_listed_queries_are_answered_on_a_secret`, `::a_secret_being_typed_never_becomes_a_kill`.

## SEC-0117 No principal but the owner writes the pasteboard; kills of two principals never join

- **Date:** 2026-11-21
- **Context:** spec/security/principals.md D7 (R33), spec/input/emacs-editing.md R89, R84.
  Only remote control's commands were bracketed so that their kills stayed off the
  pasteboard; a guarded package's `kill-line` reached it.
- **Decision:** `with_principal` brackets everything it runs as remote control's commands
  were: every kill-ring entry added, and the newest if made longer, is kept off the
  pasteboard; a kill made while any principal but the owner acts is marked so as it is
  made. `kill_text` joins a kill to the newest only when the same principal made both
  (`last_kill_by`).
- **Alternatives:** refusing kill commands to guarded packages (they are edits; a package
  that cuts and pastes within a buffer is ordinary).
- **Tested:** `core/tests/principals.rs::a_guarded_principals_kills_stay_off_the_pasteboard_and_join_no_one_elses`.

## SEC-0118 Trust, grants, quitting and restarting are the owner's alone

- **Date:** 2026-11-21
- **Context:** spec/security/grants-trust.md D12 (R37), spec/input/commands.md R88. Remote
  control with `external`, a command grant or the owner's yes ran `trust-directory`,
  opened its prompt as its own and typed any directory.
- **Decision:** `trust-directory`, `untrust-directory`, `revoke-grant`,
  `save-buffers-kill-terminal`, `restart-edom`, `save-buffers-restart-edom` and
  `reload-init` are refused to every principal but the owner, whatever it holds, without
  asking; remote control's `run` refuses them before any question. Their prompts are
  owner-only (the typed-ahead delay applies).
- **Alternatives:** a grant kind for them (the point is that nothing granted reaches them).
  A client can no longer quit edom; the owner quits it.
- **Tested:** `core/tests/principals.rs::only_the_owner_changes_what_is_trusted_and_granted`.

## SEC-0119 A run with no key keeps grants and trust in memory

- **Date:** 2026-11-21
- **Context:** spec/security/grants-trust.md D13 (R43), D14 (R44, R45). A run without a web
  directory (`--no-web`, `--dev-lisp`, ...) has no seal, and read and wrote the grants and
  trust files plain: a plain file planted by any process of the owner's user was taken.
- **Decision:** such a run reads and writes neither file. What the owner grants and trusts
  there lasts until it quits, and the echo area says so once. A sealed grants file that
  cannot be read for any reason but its absence, whose tag does not hold or whose body is
  not UTF-8 is said and moved aside; one that cannot be moved is not written over. The
  tests name these files with a test seal.
- **Alternatives:** reading the Keychain key in those runs too, without a web directory
  (left to the owner: it may show a Keychain question in runs that show none today);
  reading the files read-only (a planted file would still be taken).
- **Tested:** `core/tests/grants.rs::a_run_with_no_key_reads_and_writes_neither_the_grants_nor_the_trust_file`,
  `::a_grants_file_that_cannot_be_read_is_said_moved_aside_and_not_written_over`.

## SEC-0120 A prompt the owner's key did not open ignores keys typed as it appears

- **Date:** 2026-11-21
- **Context:** spec/input/minibuffer.md R76, R77, spec/input/keymaps.md R84,
  spec/web/browser.md D8 (R152). Only owner-only questions ignored keys typed ahead: a
  `y-or-n-p` a timer, a hook or auto-revert opened while the owner typed took his next `y`
  or `RET`; a page's camera and upload questions were not owner-only at all.
- **Decision:** the editor knows whether what runs is the direct effect of the owner's key
  (`set_owner_key_effect`: on during `handle_key`, and in the session around a key's Lisp
  invoke and the prompts it answered going on). A prompt that opens while it is off ignores
  keys for `QUESTION_DELAY`, as an owner-only question does; the keys are dropped. Opening
  any prompt clears the pending keys and describe-key's reading. The permission and upload
  questions are owner-only.
- **Alternatives:** guarding every prompt (an `M-x` the owner types would lose the first
  keys of its answer); timing from the last key (a slow command's prompt is the key's too).
- **Tested:** `core/tests/editor.rs::a_prompt_the_owner_did_not_open_ignores_keys_typed_as_it_appears`,
  `core/tests/web_ask.rs::only_the_owners_typed_keys_answer_a_permission_or_upload_question`.

## SEC-0121 A guarded package binds in its own keymaps and advises its own commands

- **Date:** 2026-11-21
- **Context:** spec/input/keymaps.md R90, R91, spec/input/settings-hooks-modes.md R76. The
  host bound whatever a runtime asked, in any layer, to any command, and recorded advice of
  any command; a guarded package could rebind `C-g` in `global` or wrap `save-buffer`.
- **Decision:** `bind-key`, `unbind-key` and `label-key` carry the package whose code asks
  (optional, like `define-command`'s; the runtime takes it from `current-package`, which
  guarded code cannot change). For a guarded package the host allows only the layers of
  modes it defined (with their `/STATE` and `/localleader` layers, aliases resolved), never
  a reserved layer (`global`, evil's, the minibuffer's, `buffer:ID`, context layers), only
  commands it defined, and never the keys and remaps that answer the owner's questions.
  Command advice from a guarded package is refused unless it advises its own command.
- **Alternatives:** a protocol version bump (the field is optional, so an older runtime
  still works, as the owner's code); refusing all bindings from guarded packages (their
  modes need keys).
- **Tested:** `core/tests/principals.rs::a_guarded_package_binds_only_in_its_own_keymaps_to_its_own_commands`,
  `::a_guarded_package_advises_only_its_own_commands`, `lisp/runtime/tests/wire-test.rkt`.

## SEC-0122 The guard's roots, links and peers, and the web view failing closed

- **Date:** 2026-11-21
- **Context:** spec/security/broker.md D7, D8, D9, D11, D12; spec/web/browser.md D11, D18;
  spec/web/pdf.md R100.
- **Decision:** the readable roots leave out any root holding the home directory, `/Users`,
  `/private` or `/tmp`, or writable by others, and the add-on directory (its existence may
  still be asked about). `real` follows a dangling link by hand when `normalize-path` cannot,
  and a path it cannot resolve is refused. A guarded package whose directory holds a link
  out of it (outside `.git`), or more than 20000 entries, is not loaded. The host takes the
  runtime's one connection only from a process of the user's uid. `is_local_host` covers
  0/8, broadcast, multicast, 198.18/15, IPv4-compatible and NAT64 forms and `.lan`,
  `.home`, `.corp`, `.intranet`. Without the local network guard only local pages load; a
  download or host PDF that cannot be quarantined is removed and failed; a replaced PDF
  copy is a copy renamed into place.
- **Alternatives:** loading a package with outward links but checking each open twice
  (still racy); letting the web view load public pages with a warning (fails open).
- **Tested:** `lisp/runtime/tests/package-test.rkt` (three cases), `lisp-host/src/child.rs`,
  `core/src/net.rs::tests::every_local_range_and_home_name_is_local`,
  `webview/src/guard.rs::tests::without_the_guard_only_local_pages_load`.

## SEC-0123 A guarded package cannot end the runtime or lift Elisp's bounds

- **Date:** 2026-11-21
- **Context:** spec/lisp/runtime.md D7 (reproduced: a `#lang racket/base` package's
  `(exit 3)` ended the runtime, and `custodian-shutdown-all` of its `current-custodian`
  killed it), spec/lisp/elisp-lite.md D12, D13.
- **Decision:** a guarded package's code runs under a custodian of its own, made under the
  runtime's at its first call, and with an `exit-handler` that raises. `check-depth` runs at
  every depth, a value of `max-lisp-eval-depth` that is no positive integer counting as
  1600, and that variable and the places the owner's Elisp writes to (`user-emacs-directory`,
  `temporary-file-directory`, `custom-file`, the backup and auto-save places) are owner-only.
  The memory limit of broker R43 is not set: Racket's memory accounting adds work to every
  major collection, which the latency gate would have to measure first.
- **Alternatives:** checking the depth only past 1500 (a lower bound would not hold);
  refusing `exit` at load by scanning the code (a guard cannot see every route to it).
- **Tested:** `lisp/runtime/tests/package-test.rkt` "a package's exit and
  custodian-shutdown-all do not end the runtime", "a guarded Elisp package may not lift the
  nesting bound or move the owner's places".

## SEC-0124 Files at planted names, frames before their bytes, programs where trust resolved

- **Date:** 2026-11-21
- **Context:** spec/core/session.md D2, D5, spec/core/transactions.md D11,
  spec/platform/terminals.md D13, D17, spec/platform/processes.md D10, D12,
  spec/security/principals.md D8.
- **Decision:** edom's own files are written with `write_private_here`, which resolves the
  directory but not the name, so a link planted at the name is replaced; files the owner
  names (exports, a dictionary) still write through links. The start marker is read with
  the bounded, non-blocking read. `edom-ptyd`'s hello has one deadline, and a frame is not
  allocated from its length alone. A program that runs a directory's code starts in that
  directory as trust resolved it; a guarded package's `process-start` with a `dir` runs
  code from it, so it needs the owner's trust there. `setq-local` from another principal
  refuses a secret prompt's buffer and the owner's question's.
- **Alternatives:** never following a link at any file's name (the owner keeps config files
  as links into another repository).
- **Tested:** `core/src/fs.rs::tests::a_link_at_a_private_files_name_is_replaced_not_followed`,
  `shell/src/startup.rs::tests::a_fifo_at_the_marker_does_not_hang_the_start`,
  `terminal/src/ptyd/server.rs::tests::the_hello_has_one_deadline_not_one_per_read`,
  `terminal/src/ptyd/wire.rs::tests::a_frame_is_not_allocated_from_its_length_alone`,
  `core/tests/grants.rs::a_program_that_runs_a_directorys_code_starts_where_trust_resolved_it`,
  `core/tests/principals.rs::a_guarded_principal_sets_nothing_in_a_secret_prompts_buffer`.

## SEC-0125 A client's text is one line, and tokens are read only from private files

- **Date:** 2026-11-21
- **Context:** spec/platform/remote-control.md D19, D20, D22.
- **Decision:** whatever a client chose that the log, the echo area or a question shows goes
  through `one_line` (line breaks, controls and bidirectional controls become U+FFFD), the
  question's arguments and keys also cut to 200 characters. `edom-ctl` reads its token only
  from a plain file, not a link, private to the user; `edom-edit` also requires the file's
  owner to own the directory it is in.
- **Alternatives:** escaping with `{:?}` (still unbounded, and the log line still splits on
  other line separators).
- **Tested:** `core/src/remote_control.rs::tests::the_clients_text_is_one_line_and_cut`.

## SEC-0126 A guarded principal's prompts and timers are bounded

- **Date:** 2026-11-21
- **Context:** spec/security/principals.md D10, D11, spec/lisp/control-library.md D15.
- **Decision:** a principal other than the owner opens at most 5 prompts in 10 s (`busy`
  past it, nothing opened) and holds at most 100 of the 1000 timers. The rule's other half,
  refusing a timer's or hook's prompt while the owner types, is met instead by SEC-0120:
  such a prompt opens but ignores the keys typed as it appears.
- **Alternatives:** one bound for all principals (one package takes the owner's share).
- **Tested:** `core/tests/principals.rs::a_guarded_package_opens_at_most_five_prompts_in_ten_seconds`,
  `::a_guarded_package_holds_at_most_a_hundred_timers`.

## SEC-0127 Remote control's leftovers: the count, the moment of a yes, the hold

- **Date:** 2026-11-21
- **Context:** spec/platform/remote-control.md D11, D14, D16, D17, D18, D21.
- **Decision:** the listener's own answers (`busy`, `too-large`, `unauthorized`,
  `stopped`) leave a connection's count of waiting requests alone (`Outbox::refuse`), so
  64 is a bound. A yes approves the command, not the moment: at the take-up of an approved
  `run` or key, an owner-only question or a foreign prompt still answers `busy`. A
  forwarded launch's URLs open with `forwarding` set, which is not the owner's act, so the
  hold stays. A held buffer asks the mode line for no head (no `jj` or `git` for its
  project) and is left out of the session file, so it never comes back as the owner's. An
  edit request or a forwarded launch names at most 64 items, else it is refused whole.
- **Alternatives:** restoring a held buffer held (the hold would have to be written down
  and trusted again at the start); cutting a request at 64 items (the client would not
  know what was left out).
- **Tested:** `rc::busy_answers_never_let_a_further_request_in`,
  `rc::a_yes_does_not_skip_the_prompt_checks`,
  `core/tests/edit_server.rs::a_url_in_a_forwarded_launch_does_not_end_the_hold`,
  `::a_request_of_more_than_64_items_is_refused`,
  `packages/vc/tests/vc.rs::a_held_buffer_asks_for_no_head`,
  `core/tests/session.rs::a_held_buffer_is_left_out_of_the_session`.

## SEC-0128 Owner packages fail closed; what a guarded principal reaches is checked where it acts

- **Date:** 2026-11-22
- **Context:** spec/security/principals.md D4, D13, D14; spec/engine/faces-themes.md D12,
  D13; spec/core/tree.md D6; the grant question's answers.
- **Decision:** an unset owner-package set makes no package the owner's
  (`is_owner_package`); only `LispHost::from_stream`, for fake peers, and tests that stand
  in for such a host call `set_every_package_owner_for_tests`. An `ops` batch naming an
  invoke that has ended is refused `not-running`, as the other requests were. The host
  checks a guarded package's `define-face` in the core (`guarded_face_problem`): no face
  edom, a native package or another Lisp package has, and readable (contrast 3) in every
  built-in theme as it resolves there, theme colours by name and inheritance included. A
  Lisp batch applied while a principal other than the owner acts reaches only nodes
  inside its buffer's `document` element. What is said after a grant question is answered
  names the package and target cleaned, as the question did.
- **Alternatives:** keeping the open default and setting the owner set in every host
  (forgetting it is the bug); refusing faces in the runtime alone (an escape of the guard
  would get past it); resolving a refused face against the current theme only (a theme
  switch would show the hidden text).
- **Tested:** `core/tests/principals.rs::an_unset_owner_set_makes_no_package_the_owners`,
  `lisp-host/tests/fake_peer.rs::a_batch_of_an_ended_invoke_is_refused`,
  `core/src/faces.rs::tests::a_guarded_package_does_not_redefine_a_face_of_edoms_or_anothers`,
  `::a_guarded_face_by_theme_colour_or_inheritance_stays_readable`,
  `core/tests/batch.rs::a_guarded_batch_reaches_only_its_buffers_nodes`,
  `core/tests/grants.rs::the_answer_to_a_grant_question_is_said_cleaned`.

## SEC-0129 Files: names cleaned, links said, nothing written through a link

- **Date:** 2026-11-22
- **Context:** spec/core/files.md D10, D11; spec/core/session.md D3; spec/packages/vc.md
  D12, D15.
- **Decision:** a buffer name taken from a file's name (and the directories that tell two
  apart) goes through `shown_name`. A visit whose resolved file is not under the resolved
  directory its path names says `P is a link to Q`. A backup is made with `O_EXCL` and
  copied into the descriptor opened (`RealFs::copy_file`). A path from a version control
  program's output is acted on only when relative with no `..` (`edom_vc::checked_path`),
  and the rebase list and `.gitignore` are written with `write_in_repo`: a link at the
  name fails, and the write renames over the name (`FileAccess::write_atomic_here`).
- **Alternatives:** refusing to visit through such a link (Emacs visits it, and dotfile
  repositories are made of them); `O_NOFOLLOW` opens through a new file-system call (the
  rename gives the same guarantee with what the broker has).
- **Tested:** `core/tests/files.rs::buffer_names_from_file_names_are_cleaned`,
  `::a_visit_through_a_link_out_of_its_directory_says_so`,
  `core/src/fs.rs::tests::a_copy_never_writes_through_a_link_at_its_name`,
  `::writing_here_replaces_a_link_and_never_writes_through_it`,
  `packages/vc/src/lib.rs::tests::a_path_from_output_is_acted_on_only_inside_the_repository`.

## SEC-0130 helia, agda and bookmark: contained paths, owner-only settings, bounded daemon lines

- **Date:** 2026-11-22
- **Context:** spec/packages/helia.md 3, 4, 10, 15, 18, 19; spec/packages/agda.md D4;
  spec/packages/bookmark.md D11, D15.
- **Decision:** helia's paths are held under the root (`under_root`), its PDF to
  `ROOT/ASSETS/PDF-DIR/ID.pdf` (`PdfConfig::file`), its reader opens only http, https and
  mailto links, and `helia-sync-mode` asks for trust. A daemon line is at most 64 MiB and
  an exchange's answer 16 MiB, read within its timeout in all (`core/src/net.rs`). An Agda
  module name with an empty or `..` part, `/`, `\` or NUL names no file. Every bookmark
  setting is `owner_only` (a new `SettingSpec` flag, checked with the program settings),
  and the profile copy's directory is made by the broker's new
  `FileAccess::create_private_dir` (one `mkdir` with mode 0700, failing on a name in use).
- **Alternatives:** owner-only for the sync settings alone (`default-file` names where the
  list is written, which is as much the owner's); `create_private_dir_all` (it succeeds on
  a directory already there, which another process could have made).
- **Tested:** `packages/helia/src/lib.rs::tests::paths_from_helia_stay_under_the_root`,
  `packages/helia/src/pdf.rs::tests::a_pdf_is_written_only_under_the_asset_directory`,
  `packages/helia/src/html.rs::tests::only_web_and_mail_links_become_url_targets`,
  `packages/helia/tests/helia.rs::sync_mode_is_not_turned_on_in_an_untrusted_tree`,
  `core/src/net.rs::tests::a_daemon_line_over_the_limit_closes_the_connection`,
  `::an_exchange_is_bounded_in_size_and_in_time`,
  `packages/agda/src/library.rs::tests::a_module_name_names_a_path_only_below_a_root`,
  `packages/bookmark/tests/bookmarks.rs::the_bookmark_settings_are_the_owners_alone`,
  `core/src/fs.rs::tests::a_private_directory_is_new_and_the_owners_alone`.

## SEC-0131 Guarded code declares only its own modules, in a namespace of its own

- **Date:** 2026-11-22
- **Context:** spec/lisp/runtime.md D9, D10, D11.
- **Decision:** guarded code's `current-eval` refuses to evaluate while
  `current-module-declare-name` names a module outside the package's directory, and its
  `current-load/use-compiled` declares every library from its own file with the runtime's
  evaluator, load handler, resolver, inspector and readtable, whatever handlers the package
  set. A guarded call starts with no blanket grant and in a namespace of the package's own
  that shares the runtime's module registry; `eval-region` of a guarded package's text uses
  a control namespace of that package's. Places (D9) stay open: Racket CS 9.3 gives no way
  to keep `'#%place`'s `dynamic-place` from code that can require `racket/base`, so R94
  waits for the process sandbox or for refusing guarded Racket packages; the owner's
  configuration loads none.
- **Alternatives:** a module name resolver that refuses names (guarded code sets its own);
  a module registry without `'#%place` (every registry with `racket/base` has it); one
  fresh namespace per call (its cost on every call, for nothing a cached one lacks).
- **Tested:** `lisp/runtime/tests/package-test.rkt` "a guarded package may not declare a
  module under another's name", "a guarded call does not get the namespace the caller
  evaluates in", "a guarded call does not get the caller's blanket grants".

## SEC-0132 A guarded principal sees and undoes only its own variables, hooks and advice

- **Date:** 2026-11-22
- **Context:** spec/lisp/control-library.md D19, D20, D21.
- **Decision:** for a guarded principal, `symbol-value` answers settings and its own
  variables only, and its `define` leaves another principal's record; `hook-functions`,
  `remove-hook`, `advice-remove` and `advice-mapc` see only its own entries, and an advice
  name is its package's; `elisp-package` is the owner's alone. The owner's code sees and
  removes everything. Remote control's `eval` is such a principal, so it no longer lists
  the owner's or a package's hook functions.
- **Alternatives:** per-principal tables (every reader of the registry would change);
  refusing `hook-functions` to guarded code (it lists its own legitimately).
- **Tested:** `lisp/control/tests/principals-test.rkt` (four cases),
  `lisp/init/tests/remote-control-test.rkt` "a value a package made prints as remote
  control, not as the owner (SEC-0081)".

## SEC-0133 A guarded principal takes over no other principal's names, layers, prompts or settings

- **Date:** 2026-11-22
- **Context:** spec/lisp/control-library.md D18, spec/input/commands.md R92 to R95,
  spec/input/keymaps.md R95 to R98, spec/input/minibuffer.md R85 (reopened),
  spec/input/settings-hooks-modes.md R83, spec/security/principals.md D16,
  spec/packages-system/packages.md D18.
- **Decision:** a guarded package may not define a Lisp command or a mode another
  principal defined (`not-allowed`, commands R94's message, in the core and in the
  runtime's table), nor a command name that does not draw as itself, nor more than 65536
  Lisp commands; a docstring is cut to 64 KiB. Its mode's layer must be its own or new;
  a remapping is judged on the parsed key and names only its own command as `FROM`; and
  while an owner-only or secret prompt is open, no guarded package's layer takes part in
  the minibuffer's lookup. It changes no prompt it did not open (its candidates,
  completion, history, input, or quitting it). `setq-local` sets only its own settings or
  modes, in the invocation's buffer. Bindings and advice made inside an invoke are for the
  invoke's principal (the runtime sends `invoke`). `use-package-declare` and
  `package-trust` are the owner's alone. `run-mode-body`, which the runtime defines under no
  package, acts for the package that defined the mode it runs (the host looks the mode up),
  not for `(unknown)`: the owner's mode bodies set the owner's settings, a package's its own.
- **Alternatives:** `effect-denied` for redefinition (control-library R119 says so;
  commands R94 says `not-allowed`, which keymaps' refusals use too); answering `busy` to
  a binding made inside another's invoke (the runtime could not tell why).
- **Tested:** `core/tests/principals.rs` (`a_guarded_package_takes_over_no_other_principals_command_or_mode`,
  `a_guarded_mode_borrows_no_layer_that_is_not_its_own`,
  `a_guarded_package_remaps_only_its_own_commands_however_the_remap_is_written`,
  `a_guarded_packages_layer_takes_no_part_in_a_secret_prompt`,
  `a_guarded_package_changes_none_of_a_prompt_it_did_not_open`,
  `setq_local_from_a_guarded_package_sets_only_its_own_settings`,
  `only_the_owner_declares_packages_and_asks_their_trust_again`),
  `lisp-host/src/host.rs::principal_tests` (bindings, redefinition),
  `lisp/control/tests/principals-test.rkt` "a guarded package does not take over another
  principal's command".

## SEC-0134 Deferred work and pending keys keep their principal

- **Date:** 2026-11-22
- **Context:** spec/security/principals.md D17, D18, spec/platform/remote-control.md D25 to
  D27, spec/security/grants-trust.md D16.
- **Decision:** a use-package lazy call records the principal that ran the stub and runs
  for it, as far as the Lisp invoke it starts; pending keys are one principal's, and a key
  of another clears them and any keymap wait; another principal's keys waiting for a
  keymap are dropped rather than replayed as the owner's. Lazy calls and replayed keys
  run "deferred" and end no remote-control hold. An owner-only question is not answered
  while another principal acts, whatever key it fed.
- **Alternatives:** recording "serving" with the call and serving again later (the
  request may be answered by then; running as remote control's principal holds it to the
  same checks); answering a client's key `busy` while the owner's keys are pending
  (remote-control R116's wording; clearing gives the same safety without a new outcome).
- **Tested:** `core/tests/use_package.rs::a_stub_another_principal_ran_runs_its_command_for_that_principal`,
  `core/tests/principals.rs::keys_pending_for_one_principal_do_not_complete_with_anothers`,
  `::a_key_remote_control_feeds_answers_no_question_only_the_owner_answers`.

## SEC-0135 A process is its starter's

- **Date:** 2026-11-22
- **Context:** spec/platform/processes.md D16.
- **Decision:** `process-send`, `process-close` and `process-kill` carry `invoke` and
  `package`; the host records the principal each process was started for and refuses
  (`unknown-process`) a request made for another principal; the owner's code reaches every
  process of the runtime. The runtime makes the same check before sending.
- **Alternatives:** one runtime per principal (decision 0070's single runtime stays).
- **Tested:** `lisp-host/src/host.rs::principal_tests::a_guarded_package_reaches_only_the_processes_it_started`,
  `lisp/runtime/tests/process-test.rkt` "a guarded package may not write to, close or kill
  the owner's process".

## SEC-0136 Buffers whose text a program runs take only the owner's edits

- **Date:** 2026-11-22
- **Context:** spec/packages/magit.md D14, spec/packages/wgrep.md D4.
- **Decision:** a buffer may be marked owner-edits-only (`set_buffer_owner_edits_only`,
  in the package API); any edit of it while another principal acts, a native command's or
  a Lisp batch's, is `effect-denied`. magit's rebase lists and wgrep's editable exports are
  marked.
- **Alternatives:** recording who made each edit and refusing at `Z Z` / `C-c C-c` (the
  text would already hold it; the owner reviews what he sees).
- **Tested:** `core/tests/principals.rs::a_buffer_of_the_owners_edits_takes_none_of_another_principals`.

## SEC-0137 A secret reaches nobody, and another principal's prompt says whose it is

- **Date:** 2026-11-22
- **Context:** spec/security/principals.md D20 (settled), spec/input/minibuffer.md R81,
  R88, R90, R93, R94, spec/lisp/control-library.md D23, spec/packages/jinx.md D8.
- **Decision:** R90 holds over R28: on a concealed buffer the position queries (`point`,
  `point-max`, `rev`, `region`, ...) are refused to every Lisp caller, remote control's
  buffer view gives no point or length, and no change summary is queued. The undo
  visualizer draws a concealed buffer's text as bullets; jinx neither polls nor corrects
  in one. A prompt another principal opens is shown as `[NAME] PROMPT`, a secret it reads
  too, and keeps a history of its own; such a secret counts against its 5 prompts in 10 s,
  while the owner's own owner-only questions are not counted. A mixed batch leaves no
  more than 64 KiB in the minibuffer.
- **Alternatives:** answering positions to the owner's Lisp only (queries carry no
  principal; the owner's code has no use for a secret's length).
- **Tested:** `core/tests/principals.rs` (`a_secrets_length_and_timing_reach_nobody`,
  `a_prompt_another_principal_opens_says_whose_it_is`, `the_undo_visualizer_draws_no_secret`,
  `a_mixed_batch_puts_no_more_than_64_kib_in_the_minibuffer`),
  `packages/jinx/tests/jinx.rs::a_secret_being_typed_goes_to_no_checker`.

## SEC-0138 A timer's wait is bounded

- **Date:** 2026-11-22
- **Context:** spec/lisp/control-library.md D17.
- **Decision:** a timer's wait or repeat is at most 1,000,000,000 seconds (about 31 years);
  more from Lisp is `bad-input`, and the core cuts what it is handed directly to that, so
  no `Instant` arithmetic overflows. `auto-save-timeout` and `auto-revert-interval` are cut
  the same way.
- **Alternatives:** saturating every addition (each new caller would have to remember).
- **Tested:** `core/tests/principals.rs::a_timer_of_any_length_neither_panics_nor_is_kept`.

## SEC-0139 The Lisp socket takes only the runtime edom started

- **Date:** 2026-11-22
- **Context:** spec/security/broker.md D16.
- **Decision:** besides being of the user, the runtime's connection must come from the
  process the host spawned (`LOCAL_PEERPID`, in the terminal glue module); another process
  of the user that connects first is refused and the start fails.
- **Alternatives:** a token in the child's environment (a process of the same user reads
  another's environment on macOS).
- **Tested:** `core/src/net.rs::tests::the_lisp_socket_takes_only_the_runtime_it_started`.
## SEC-0140 Listings do not look through links; trees copy and remove links as links

- **Date:** 2026-11-22
- **Context:** `RealFs::read_dir` followed every link to tell a directory, and dired and
  marginalia read each entry's metadata through links: a repository's link into
  `/net/HOST` blocks the editor's thread and tells HOST (dired D6, marginalia D2, helia
  R95). `copy_tree` copied a link to a file as the file (a link to `~/.ssh/id_ed25519`
  becomes a copy of the key), and `remove_tree` checked by path then acted by path (dired
  D7, D8).
- **Decision:** `FileSystem::link_metadata` (`lstat`) for listings; `read_dir` says a link is
  not a directory; `RET` on a link in dired looks it up then. `copy_tree` makes every link
  below its top again as a link (`copy_link`), links to directories included, which were
  refused before; the top is still copied as what it points to, since the owner named it.
  `remove_tree` is a trait method that `RealFs` does with `std::fs::remove_dir_all`, which
  opens each directory without following links. A link-refusing write,
  `write_atomic_here`, joins `write_private_here` (spec/security/broker.md R55 to R58).
- **Alternatives:** a time limit on each `stat` (a thread per entry); keeping the follow
  and listing links to directories as `d` (the block stays). Path completion no longer
  adds `/` after a link to a directory; accepted.

## SEC-0141 Socket lines and echo messages are bounded

- **Date:** 2026-11-22
- **Context:** an RPC connection's reader and `json_exchange` read a line with no limit; the
  echo area took any message whole, uncleaned (rendering R85, R86).
- **Decision:** 64 MiB per socket line (a helia sync exchange carries whole files); 64 KiB
  per message, cut with `…`, without `hides_text` characters and with control characters
  other than a line feed and a tab as spaces. The cut is in `set_message`, so `*Messages*`
  keeps the same text.
- **Alternatives:** cleaning only where the echo line is drawn (the log would keep the
  override); a smaller socket limit (would refuse large synced files).

## SEC-0142 Main files nest at most 256 deep; sources hold no password

- **Date:** 2026-11-22
- **Context:** a repository's main file of 10^5 nested lists overflowed the editor
  thread's stack when the manifest's data was dropped, at every start (packages-system D6);
  a planted lock line's hash could make a fetch worker panic and leave the package
  `Fetching` (D7); `https://user:TOKEN@host` sources were written to the lock (D12).
- **Decision:** `read_data` refuses lists nested more than 256 deep and `manifest_of` a
  control Lisp main file over 1 MiB, as R99 says; the lock's hashes are checked field by
  field and cut by characters; the fetch worker catches a panic as its fetch's failure; a
  source with userinfo holding `:`, a format character or more than 1,000 bytes is refused.
  The manifest is still read on the editor's thread (left: R99's first sentence).
- **Alternatives:** an iterative `Drop` for `Datum` (keeps the unbounded memory of a
  64 MiB file as `Vec<char>`).

## SEC-0143 A public page's top-level navigation to a local host is the owner's to allow

- **Date:** 2026-11-22
- **Context:** spec/web/browser-security.md R21. WebKit has no Private Network Access, and
  the local network guard (SEC-0070) blocks subresources and frames only: a public page
  could send its main frame (a link, a script, a redirect, a window it opens, a form
  `POST`) to the router, a NAS or edom's own servers.
- **Decision:** the core decides who started a navigation, since the host's view does not
  say: the first main-frame navigation after the core sent the view a load of its own
  (`Open` of a URL of the same origin, back, forward, reload) is the owner's; any other is
  the page's. A page-started main-frame navigation from a page whose host is not local to
  a local host (`http`, `https`, `ws`, `wss`) is refused and the owner asked, owner-only,
  `<origin> wants to open <url> on your network: y / n`. `y` loads it as the owner's and
  lets that origin open that host in that profile for the run (kept in memory only). The
  page it comes from is the URL last let through until a document commits, so a redirect
  of the owner's own load of a public site is the site's.
- **Alternatives:** read `WKNavigationAction.sourceFrame` and the navigation type in the
  host (a redirect has neither a different source nor a type of its own, and an owner's
  `loadRequest` has the page's frame as source); refuse without asking (breaks a sign-in
  page that sends the owner to a local service on purpose).
- **Tested:** `core/tests/web_security.rs::a_public_page_reaches_a_local_host_only_with_the_owners_yes`.

## SEC-0144 HTTPS first upgrades a page's navigation as the page's own

- **Date:** 2026-11-22
- **Context:** spec/web/browser-security.md R19. The upgrade refused a page's `http:`
  navigation and loaded the `https:` URL with `loadRequest`, an application's own load,
  which WebKit sends as the owner's (`Sec-Fetch-Site: none`, `SameSite=Strict` cookies)
  and without a form's body: a cross-site page could make edom send a request it could
  not have made itself.
- **Decision:** a page-started `GET` is upgraded by telling the script (WV-0068)
  `["replace", doc, https-url]`, so the page's document navigates itself and WebKit sends
  the request with the page as its initiator. A page-started request that is not a `GET`
  to an upgradable `http:` host is refused (`<origin> sent a form to <url> over http:
  refused`), never replayed. The owner's loads, and a page with no current mirror (a PDF
  in WebKit's viewer), are upgraded with `Open` as before; the fallback to `http:` is
  made the way the upgrade was. The host reports each navigation's method.
- **Alternatives:** WebKit's own HTTPS upgrade (`upgradeKnownHostsToHTTPS` covers known
  hosts only; a general HTTPS-first policy is not in the SDK edom builds with); `Eval` of
  `location.replace` (gives the page activation, R7).
- **Tested:** `core/tests/web_security.rs::https_first_upgrades_a_pages_navigation_as_the_pages_own`.

## SEC-0145 A page asks only from the selected window

- **Date:** 2026-11-22
- **Context:** spec/web/browser-security.md R17. The minibuffer is every window's: a page
  shown in a window that was not selected could open `prompt()` there while the owner
  typed into a terminal, and after SEC-0120's delay his keys answered the page.
- **Decision:** a page's question waits in the queue (R108's bounds) until its page is the
  buffer of the selected window; the echo area says `<origin> has a question: select its
  window to answer` when it is queued from another window. It is asked after the command
  that selects the window, or when the front end selects it on a click
  (`Editor::web_ask_waiting`). A waiting question whose page no window shows any more is
  refused.
- **Alternatives:** refuse at once (a page in a split loses its sign-in dialog); ask, and
  name the window in the prompt (keys typed ahead still answer it).
- **Tested:** `core/tests/web_security.rs::a_page_asks_only_from_the_selected_window`.

## SEC-0146 Only the owner's code reads pages without a grant for the site

- **Date:** 2026-11-22
- **Context:** spec/web/browser-security.md R29, Q5; spec/web/browser.md R187. The mirror
  made every page's text and non-secret field values readable by any Lisp package and by
  remote control's `eval`, private pages included.
- **Decision (owner, 2026-11-22):** the owner's own config always reads pages through the
  mirror. Any other principal needs a per-site grant, a new grant kind `page` whose target
  is the page's host, asked for as every grant is (`Let PACKAGE read the web pages of
  mail.example.com?`, `no` / `once` / `always`, owner-only). Private pages are never read
  by packages or remote eval, granted or not. A query now names the invoke whose code asks
  (protocol version 20) so the core knows the principal; a query without one (an init
  file, an older runtime) is the owner's, as an `ops` without an invoke is.
- **Alternatives:** refuse every guarded read of any page (breaks a package the owner
  wants on one site); a grant for all sites only (too wide for mail and banks); the
  principal of whatever invoke runs (wrong when invokes interleave).
- **Tested:** `core/tests/web_security.rs::a_guarded_package_reads_a_page_only_with_a_grant_for_its_site`,
  `protocol/src/message.rs::tests::the_packages_query_encodes_and_decodes` (the `invoke`
  field).

## SEC-0147 Every download asks where to save it; a download names edom and its source

- **Date:** 2026-11-22
- **Context:** spec/web/browser-security.md R23, R24, Q4; spec/web/pdf.md R100. A page
  could drop files into `~/Downloads` without a question, and a download's quarantine
  named neither the download nor where it came from. The third round's merge also made
  every copy read and write the bytes, so a PDF copy lost the download's quarantine.
- **Decision (owner, 2026-11-22):** every download asks, owner-only, `Save <name> from
  <host> to: `, starting at the downloads directory; nothing is replaced, an empty answer
  or leaving the prompt keeps nothing, at most 32 wait. The quarantine attribute is
  `0081;<time>;edom;<UUID>` and the file carries `kMDItemWhereFroms` (the download's URL
  and the page's) unless the page is private. Copies are `std::fs::copy` onto the name made
  with `O_EXCL`, which carries extended attributes on macOS.
- **Alternatives:** ask per site the first time (recommended before; the owner chose to be
  asked each time); ask before the bytes arrive (the response policy cannot wait for the
  owner); copy the quarantine with `getxattr`/`setxattr` (needs `unsafe` outside the
  three glue modules).
- **Tested:** `core/tests/web_security.rs::every_download_asks_where_to_save_it`,
  `webview/src/mac.rs::quarantine_tests::a_download_is_quarantined`,
  `::a_download_says_where_it_came_from`, `core/src/fs.rs::tests::a_copy_keeps_the_quarantine`.

## SEC-0148 Outside the sandbox, guarded code is written in the control Lisp or elisp-lite

*Moot in the owner's runtime since SEC-0169 (step 1 of SEC-0168): no guarded code runs there. Still the in-process guard's work inside the sandbox, as defence in depth under Seatbelt.*

- **Date:** 2026-11-22
- **Context:** spec/lisp/runtime.md D9: a guarded module written in a Racket language starts
  a place (`dynamic-place` of `'#%place`), which runs with the default security guard,
  inspector and loader, and so with the owner's rights; nothing in Racket CS 9.3 refuses it
  inside the process. The control Lisp and elisp-lite cannot name a place (elisp-lite.md
  R113). Until guarded code runs in the sandboxed runtime, the owner's runtime must not run
  guarded Racket code at all.
- **Decision:** every guarded module the runtime loads (a `--package` file, a store
  package's modules, and what they `require` from their own directory) must start, after
  white space and `;` comments, with `#lang control` or `#lang elisp-lite` (or `#!`); any
  other is refused before it runs (spec/lisp/runtime.md R103). A `--package` file's modules
  are then declared from the bytes that were checked, as the store's already are, never from
  a `compiled/` file the package could have left. The sandboxed runtime (`--sandboxed`)
  allows every language; the tests of the guard as that runtime's second layer switch the
  check off (`set-racket-language-packages!`).
- **Alternatives:** refusing `'#%place` in the module name resolver or a registry without it
  (runtime D9 says why neither holds); reading the module's expanded language instead of its
  `#lang` line (`#lang elisp-lite` expands to `racket/base`, so the reader is what tells).
- **Tested:** `lisp/runtime/tests/package-language-test.rkt`.

## SEC-0149 A guarded package loads modules only from its own directory and the installation

- **Date:** 2026-11-22
- **Context:** spec/security/broker.md D22: `guarded-loader` declared every module outside a
  guarded package's own directory with the runtime's inspector, as a library. A package
  granted a directory it may write puts a module there that requires `ffi/unsafe` (or a
  protected export of `runtime/`), requires it, and runs C with the owner's rights.
  Reproduced: such a module called `getpid` through the FFI.
- **Decision:** only an installation module (its real path under a readable root and under
  no guarded package's directory, `installation-module?`) is declared with the runtime's
  inspector; any other module outside the package's own directory is refused before it is
  read. A granted directory is data, not code (spec/security/broker.md R58).
- **Alternatives:** declaring such a module under the package's own inspector, from its
  source: it would then be declared under a name outside the package's directory, which
  R95 (`check-declare-name!`) refuses anyway, and no package needs code from a granted
  directory.
- **Tested:** `lisp/runtime/tests/package-test.rkt` "a module in a directory granted to a
  package is not a library, and is not loaded".

## SEC-0150 Fetched packages run in a sandboxed runtime of their own; the owner's never

- **Date:** 2026-11-22
- **Context:** SEC-0108's spike showed Racket CS runs under a deny-by-default Seatbelt
  profile and that the profile holds with the in-process guard switched off, and gave go
  for the design's steps 2 and on. The guard's passes found ways out of the in-process guard
  that no change inside the process closes (runtime D9: a place; broker D22: a library in a
  granted directory, since fixed; printers, aborts, plumbers, the FFI, declarations under
  another module's name). SEC-0148 keeps guarded Racket code out of the owner's runtime;
  this decision gives it, and every fetched package, a process the OS confines.
- **Decision:**
  - **Two runtimes, one sandbox shared.** With `HostConfig::sandbox` set (the app sets it
    whenever its run has a package store), a session runs the owner's runtime as before and
    one sandboxed runtime, spawned side by side, for the `--package` files and the packages
    `use-package` loads from the store. Elisp libraries the init files load, `#:load-path`
    packages and remote control's `eval` stay in the owner's runtime under the in-process
    guard, in the languages that cannot name Racket (R103): they share the owner's heap
    by design (the owner's Elisp calls dash's functions directly), and remote eval is
    control Lisp, confined. One sandbox for all rather than one per package: a runtime costs
    about 140 MiB idle (SEC-0108's 143.5 MiB; this round's numbers in
    `docs/design/measurements.md`), and the owner's configuration may fetch a dozen
    packages; what one sandbox loses (an escape of the guard inside it reaches the other
    fetched packages, D27) is far less than what the OS boundary gains over the owner.
    Packages with process grants are the first to get one of their own later.
  - **Routing** (`lisp-host/src/route.rs`): each host keeps its connection; what the editor
    queues for "the runtime" is split by whose it is. Ids are each runtime's: the sandbox
    numbers its requests, hook handlers (timers too) and advice from 2^40 + 1
    (`--id-base`), its host its invokes from 2^40, so the editor's keys never collide and
    no translation is needed; the sandbox's host refuses an id below the base. Invokes go
    to the runtime whose connection defined the command; a `run-command` of the other
    runtime's command is forwarded and answered back; advice across runtimes is not run.
    The sandbox's requests that name no principal are `(unknown)`'s, never the owner's.
  - **`#:config`.** The init files' `#:config` for a fetched package stays in the owner's
    runtime, where it was declared; when the sandbox has loaded the package the core
    sends the owner's runtime `run-config` (protocol 20), and says the package loaded
    (its keys and lazy calls run) only once that runtime answers. It reaches the package
    through the core (settings, keys, hooks), not by calling its functions.
  - **Failure.** A sandbox that does not start (no `sandbox-exec`, a profile refused, a
    timeout) is never replaced: its packages do not load, and the echo area says so. A
    sandbox that ends is said once; its commands fail `lisp-dead`; the owner's runtime goes
    on; nothing restarts it but `restart-lisp` and `reload-init` (a crash may be an attack,
    a loop costs a start each time).
  - **What it reaches.** Files of directories the owner granted a package, through the
    core: protocol 20's `file` request, which elisp-lite's file functions send when the OS
    refuses them (EPERM); programs through `process-start` as before. No network: there
    is no brokered path yet (D26). The profile is SEC-0108's; the runtime is told
    `--sandboxed` (every language for guarded code, no default init file).
  - **The escape suite** now runs every known way out with the guard off under the host's
    profile (place, future, `ffi/unsafe`'s `open` and `system`, a declaration under
    `racket/date`'s name, a printer, an abort, a plumber, a Unix socket through the FFI, a
    library written and loaded, besides SEC-0108's), each succeeding unsandboxed and failing
    with EPERM inside; and, end to end, a guarded Racket package's place in the sandbox is
    refused the key.
- **Alternatives:** one sandbox per guarded package (measured; the memory decides);
  translating ids in the host instead of numbering them in the runtime (handler ids travel
  inside values too, as a timer's argument); restarting a dead sandbox automatically;
  serving files by passing descriptors (needs `unsafe` in lisp-host and FFI in the runtime);
  keeping Elisp libraries of the init files in the sandbox (needs calls across processes,
  the design's step 5, not built).
- **Tested:** `tests/integration/tests/sandbox.rs`, `lisp-host/src/host.rs::sandbox_tests`,
  `lisp-host/src/route.rs::tests`.

## SEC-0151 A guarded package advises only its own functions, and advice keeps to its function

- **Date:** 2026-11-22
- **Context:** spec/lisp/control-library.md D24: `advice-add` kept function advice by the
  function's bare name and ran it on every function of that name, so a guarded package's
  `:around` or `:filter-return` saw and replaced what the owner's functions take and give.
  The core checks command advice only; function advice runs in the runtime.
- **Decision:** `make-advisable` records the package of the file that defines each function;
  `advice-add` decides the piece's target before keeping it (the caller's own function of
  that name, else the one definer's) and refuses a guarded caller whose target is
  another's or ambiguous; a function runs only advice targeted at its own file's
  definition. Command advice is as before (the core's check, R76 of settings-hooks-modes).
- **Alternatives:** refusing function advice to guarded code altogether (packages advise
  their own helpers); keeping one advice list by name and filtering at call time by the
  adder's package (advice of the owner's code on a package's function would then still
  reach every function of the name).
- **Tested:** `lisp/control/tests/principals-test.rkt` "a guarded package advises only its
  own functions, and advice keeps to its function".

## SEC-0152 A guarded Elisp package's functions, features, zones and catches are its own

- **Date:** 2026-11-22
- **Context:** spec/lisp/elisp-lite.md D15 to D18, from the third pass: a guarded package
  redefined another guarded package's functions; a `provide` of a feature satisfied every
  `require` of it, whoever provided it; a zone read through a guarded package's `TZDIR`
  was cached for everyone; an Elisp entry on one thread reset the catches and the depth of
  Elisp parked on another.
- **Decision:** a function cell is the guarded package's to set only while empty or its
  own; a feature carries its provider, and a `require` of another principal's feature,
  unless the provider is the owner, the requirer or the package the feature is named
  after, loads the library instead; zones are cached by `TZDIR` and name, at most 1,024;
  the depth and the catches are preserved thread cells. The owner's declaration letting a
  compatibility library redefine named functions (R115's MAY) is not built.
- **Alternatives:** keeping features per principal (a library the owner loads is then
  loaded again for each package that needs it); thread cells that start empty (a guarded
  call's thread could then not throw to its caller's catch, which the macro test relies
  on, and the depth bound would restart at each crossing).
- **Tested:** `lisp/runtime/tests/elisp-guard-test.rkt`.

## SEC-0153 Descriptors: the runtime's limit raised, a guarded package's ports bounded

- **Date:** 2026-11-22
- **Context:** spec/lisp/runtime.md D14: a GUI app on macOS starts with a soft limit of 256
  open files, which the runtime inherits, and nothing counted a package's ports: a package
  that leaves 250 files open makes the owner's next `require` fail with `Too many open
  files`.
- **Decision:** the runtime raises its soft `RLIMIT_NOFILE` to 4,096, or the hard limit,
  before it loads anything (`runtime/limits.rkt`, through the FFI in the runtime's own
  module, so no `unsafe` in Rust); the guard refuses a guarded package's open, connect or
  listen while its custodian and those below it manage 256 ports, TCP listeners or UDP
  sockets (`WHO: P has 256 files open`). Counting walks the custodian tree at each check,
  stopping at 256.
- **Alternatives:** `setrlimit` in the shell before spawning (an `unsafe` call outside the
  three glue modules, or a fourth); a counter kept by wrapping every opening function (the
  guard already sees each open, and custodians already know what is open).
- **Tested:** `lisp/runtime/limits.rkt`'s test, `lisp/runtime/tests/package-test.rkt` "a
  guarded package holds at most 256 files open, and the runtime opens on".

## SEC-0154 The owner's checked files are compared in Unicode's composed form

- **Date:** 2026-11-22
- **Context:** spec/lisp/runtime.md D17: the owner guard keyed checked files by their path
  as given; APFS finds `café.rkt` by its NFC and NFD names alike, so a file the host listed
  in one form and the init required in the other was refused as not checked. Reproduced.
- **Decision:** `normal` puts every path in NFC, for the keys and for the directory test.
  The file read is the one the system finds, whose bytes are still hashed (decision 0035).
- **Alternatives:** asking the file system for its stored spelling (`realpath`), which also
  settles case (broker D23), through the FFI on every load.
- **Tested:** `lisp/runtime/tests/owner-test.rkt`.

## SEC-0155 edom's own relays are refused in every spelling

- **Date:** 2026-11-22
- **Context:** spec/security/broker.md D24: `guarded_program` compared the program's file
  name with `edom-ptyd` and `edom-ctl` exactly; on a case-insensitive volume `EDOM-PTYD`
  runs `edom-ptyd`, and a link of another name runs the file it points to.
- **Decision:** compare ignoring ASCII case, and for a program given by path, also the
  name of the file the path resolves to. The names are ASCII without `k`, `s` or `i`, the
  letters Unicode folding reaches from other characters, so no other spelling exists.
- **Alternatives:** comparing the file's identity (device and inode) with edom's own
  binaries (a copy defeats it as it defeats names; R69 of processes covers copies).
- **Tested:** `core/tests/grants.rs::edoms_own_relays_are_refused_in_every_spelling`
  (after cargo may run).

## SEC-0156 The guard compares the spelling the file system stores

- **Date:** 2026-11-22
- **Context:** spec/security/broker.md D23: the guard resolved links with `normalize-path`,
  which keeps the case and normalization it is given; on macOS's case-insensitive volumes a
  granted `~/Notes` reached as `~/notes` was refused, and the question then named the
  unresolved spelling, so granting it asked again. Reproduced.
- **Decision:** `real` takes the stored spelling of the existing part of a path from
  `realpath(3)`, through the FFI in the runtime's own module; the question names the
  directory as `real` gives it (links followed, stored spelling). A spelling the loader's
  own-directory test does not recognise is refused, as R59 allows.
- **Alternatives:** folding case and normalization by hand (wrong on a case-sensitive
  volume, and APFS's folding is not Racket's); comparing device and inode of each
  ancestor (a `stat` per component per check).
- **Tested:** `lisp/runtime/tests/package-test.rkt` "a granted directory is one directory in
  every spelling the volume takes".

## SEC-0157 The sandbox starts only for something to run, and after the first frame

- **Date:** 2026-11-22
- **Context:** SEC-0150 started the sandbox whenever the run had a package store, so an
  owner whose configuration uses only native packages paid a second runtime (about 110
  MiB, and 150 ms before `ready`) for nothing; and the session waited for the sandbox
  before the first frame.
- **Decision:** with no `--package` file the sandbox is not spawned at start
  (`SandboxState::Idle`); the first load of a package it is to hold spawns it, its
  handshake runs on a thread of its own (a runtime given no file sends nothing before
  `ready`), and the loads wait for it; a later pump takes it in. With `--package` files it
  is spawned beside the owner's runtime and waited for at the first key or pump, after the
  first frame. Nothing is said unless the start fails. The event loop's waker is kept by
  the session for a sandbox that starts later (`Session::set_lisp_waker`).
- **Alternatives:** starting it after the first frame always (still the memory for an
  owner who never fetches); a timer or idle start (the cost without the need).
- **Tested:** `tests/integration/tests/sandbox.rs::no_sandbox_runs_while_nothing_is_to_run_in_it`,
  `::a_sandbox_with_packages_is_waited_for_after_the_session_is_made`,
  `tests/integration/tests/use_package.rs::a_fetched_package_loads_in_the_sandbox_and_its_config_runs_in_the_owners_runtime`.

## SEC-0160 Brokered file requests on a worker; a read is refused by its reply's size

- **Date:** 2026-11-22
- **Context:** the sandbox's `file` requests (R66) were made on the editor's thread, so a
  guarded package writing a cache on a network volume held the owner's typing
  (spec/security/broker.md D28); a read of a binary file failed with the frame's size, not
  the file's (D34).
- **Decision:** the host checks the grant on the editor's thread and hands the request to
  one worker thread of its own, which makes the requests in the order they came and
  queues each reply on the connection when done; at most 64 wait, past that one is
  refused. A read keeps the 8 MiB bound and is refused with `too-large` naming the file's
  size when its reply, as written, would not fit one frame.
- **Alternatives:** a thread per request (reorders a package's write and its next read);
  a bound that always fits (1.6 MiB, as a control character takes ten bytes); holding
  each request to the pump slice (a system call cannot be stopped).
- **Tested:** `lisp-host/src/host.rs::sandbox_tests::a_brokered_file_request_does_not_hold_the_editors_thread`,
  `::a_brokered_read_fits_one_reply_or_says_the_files_size`.

## SEC-0161 A runtime that stops reading is ended at 64 MiB; one pump slice for both

- **Date:** 2026-11-22
- **Context:** notifications were queued for a runtime whatever its outbox held
  (spec/lisp/runtime.md D18), and each host pumped for its own slice (D19).
- **Decision:** a frame that would take the outbox past 64 MiB ends the connection as a
  protocol error, "the runtime stopped reading: N bytes wait for it": the owner's
  runtime's death, or the sandbox's end. `Session::pump` serves the owner's runtime for up
  to its slice and the sandbox for what is left of it, at most half.
- **Alternatives:** dropping notifications past a bound (a runtime that misses
  after-change summaries goes wrong quietly); a slice each, halved (the owner's runtime
  waits for the sandbox's half when it has work).
- **Tested:** `lisp-host/src/conn.rs::tests::a_runtime_that_stops_reading_is_disconnected_at_the_bound`,
  `lisp-host/src/session.rs::tests::one_pump_slice_bounds_both_runtimes`.

## SEC-0162 What is made from a page is the page's

- **Date:** 2026-11-22
- **Context:** the reader of a private page was a `default` rendered page: in the history,
  in the session file and read by any principal; the commands that copy a page's text or
  URL checked no principal (spec/web/browser-security.md D33).
- **Decision:** the reader is made in its page's profile before its document is shown and
  is kept in `WebPages::readers`, which `reading_page_of` reads as a page; a private-profile
  page of any kind is left out of the session. `web-reader`, `web-yank-text`,
  `web-copy-url` and `web-copy` refuse an acting principal that may not read the page, with
  R29's messages. A page has at most 3 downloads waiting for their question.
- **Alternatives:** refusing the reader of a private page (the owner's own use); a reader
  that is not a page buffer (loses its links).
- **Tested:** `core/tests/web_security.rs::a_reader_is_its_pages_and_copying_a_page_needs_its_grant`,
  `::a_page_downloading_in_a_loop_leaves_room_for_another_pages_download`.

## SEC-0163 A brokered file request is resolved and checked when the worker makes it

- **Date:** 2026-11-22
- **Context:** SEC-0160 moved brokered file requests to a worker but kept the grant check,
  links resolved, on the editor's thread when each request arrived: a burst of `rename`,
  `rename`, `write` was all checked before the first ran, so a link already in the granted
  directory could redirect the write out of it; queued requests ran after the runtime ended
  or the grant was revoked; resolving a path waited on a stuck volume on the editor's thread
  (spec/security/broker.md D35, D36).
- **Decision:** the editor's thread checks only a request's form (`parse_file_request`);
  the worker resolves the paths and checks the grant against the editor's shared grants
  table immediately before making each request (`check_file_request`). A stop flag set when
  the runtime ends, and the connection's state, keep the worker from making what is still
  queued. A grant the worker finds missing is queued for the editor's thread, which asks
  the owner at its next pump (the request is answered `not-granted` at once).
- **Alternatives:** descriptors opened component by component without following links
  (`openat` with `O_NOFOLLOW`, R75's other way): needs `unsafe` outside the three glue
  modules or a new dependency; one request at a time with the check on the editor's thread
  (holds it on a stuck volume).
- **Tested:** `lisp-host/src/host.rs::file_worker_tests` (a burst through a link, a revoked
  grant and an ended runtime, a stuck `realpath`).

## SEC-0164 The history is encrypted with the cookie key

- **Date:** 2026-11-24
- **Context:** spec/web/browser-security.md Q8, R48. The history file named every page
  of `default` visited, in plain text, to any process of the owner's and to backups; the
  cookie jars and the site data were already sealed with the Keychain's key.
- **Decision:** in a run that seals its cookies the history file is `edom-history 2` and
  the version 1 text encrypted with AES-256-GCM under a key derived from the cookie key
  (`Vault::encrypt_file`, label `edom secret file key 1`; the purpose and a generation in
  the additional data; the newest generation kept with the key, so an older copy is
  refused). The history waits for the key as the sealed web files do, and what is done
  meanwhile is done again over the file's pages. A plain file is taken once, while no
  encrypted history was written with the key, and written again encrypted at once; after
  that a plain one is refused and left. Without the key the file is left as it is. Older
  builds read the new file as not UTF-8 and keep it (spec/web/browser.md#R194).
- **No loss (the owner lost a site's data to a bad seal at restart):** the plain file is
  copied to `history.plain.bak` (0600) before the encrypted one is written, or nothing is
  migrated; the copy is removed only when a later run has read the encrypted file back.
  An encrypted file that does not open is renamed `history.unopened[.N]`, never written
  over, a new history begun, and the copy offered (`history-restore-backup` merges its
  pages back). A kill at any point leaves either the plain file or the encrypted one, and
  the copy.
- **Alternatives:** a tag only, as the grants files have (integrity, not privacy: the
  point is that the file names no site); a file of another name (an older build would
  start a new plain history beside it).
- **Tested:** `core/tests/history.rs::the_history_is_kept_encrypted_and_a_plain_one_is_taken_once`,
  `::the_plain_history_is_kept_until_the_encrypted_one_is_read_back` (runs killed before
  and after the encrypted write), `::an_encrypted_history_that_does_not_open_is_moved_aside_and_the_copy_offered`
  and three more there, `webview/src/jar.rs::tests::an_encrypted_file_opens_only_as_itself_and_never_older`,
  `shell/src/cookies.rs::tests::the_apps_seal_encrypts_the_history`.

## SEC-0165 The history's copies are cleared with it, and an older history is taken back

- **Date:** 2026-11-24
- **Context:** spec/web/browser-security.md D38, D39; spec/security/principals.md D25.
  `clear-history` left `history.plain.bak` (every page from before the history was
  encrypted, in plain text), `history-restore-backup` merged cleared pages back for any
  principal, and an older encrypted history moved aside (a backup put back, a power loss)
  was never read again.
- **Decision:** clearing every page removes the plain copy and every `history.unopened[.N]`;
  clearing by days and `history-delete` rewrite the plain copy without those pages (a copy
  left empty, or that cannot be read or written again, is removed). `history-restore-backup`
  also merges each set-aside history that opens with the run's key, older generations
  included (`FileSeal::decrypt_older`: the tag and purpose still checked, the newest
  generation left as it is), and leaves the files; setting one aside always says the
  command. It and `web-restore-site-data` are owner-only (principals R56).
- **Alternatives:** removing the plain copy on any forgetting (loses the safety copy of
  pages the owner kept); a separate command for set-aside histories (two names for one
  "take my history back"); decrypting and rewriting set-aside histories at `history-delete`
  (they are encrypted and the owner's; clearing all removes them).
- **Tested:** `core/tests/history.rs::clearing_or_deleting_reaches_the_plain_copy`,
  `::an_older_history_moved_aside_is_taken_back_on_request`,
  `core/tests/principals.rs::only_the_owner_puts_back_an_earlier_copy_of_his_kept_state`,
  `webview/src/jar.rs::tests::an_encrypted_file_opens_only_as_itself_and_never_older`.

## SEC-0166 No principal is nobody: a request is the owner's only when it provably is

- **Date:** 2026-11-24
- **Context:** spec/security/principals.md D26, D27, D28; platform/remote-control D33;
  web/browser-security D42; lisp/control-library D28; lisp/runtime D20; packages/helia
  item 34. The ninth pass found one root cause in many places: where nothing named who a
  request was for, edom read it as the owner. The host's floor was the owner in the owner's
  runtime; `ops` and `query` named no package, so a guarded package's hook function,
  timer or thread (loaded with `#:load-path`, or `--package`) and remote control's `eval`
  past its budget read and edited as the owner; a prompt's preview read files with the
  editor's rights; helia re-ran a parked command when nobody acted, so as the owner.
- **Decision:** invert the default. A request is the owner's only when it provably is:
  the owner's key ran the owner's command (the live invoke says so), or the request names
  one of the owner's init files as its package. Everything else is the principal it
  provably belongs to, or `(unknown)`, which has no rights. Concretely:
  - Protocol 21: every `ops`, `query`, `read-from-minibuffer` and `run-command` names the
    package whose code made it (`current-package` in the runtime; the buffer backend keeps
    one package per batch and sends what is queued before another package's edit).
  - The host's `principal_of` decides every request: a named package that is not the
    owner's acts as itself whatever runs it; else a live invoke whose principal is known;
    else (no invoke, a hook's run, remote control's `eval`, which are each function's) the
    owner's init file named is the owner's and nothing named is `(unknown)`'s. A query of
    an ended invoke is refused, as its batches were. A host with no list of init files
    lets only the editor's owner packages run commands while loading.
  - A prompt another principal opened previews a file not yet open only under the opener's
    own file grant (principals R58).
  - helia keeps a command for after trust only when the owner ran it, and runs it again
    only in the buffer it was asked from; `Ed::acting_principal` tells a package who acts
    (package API 27).
  - A guarded package may not take a name an owner's, edom's or native command had and lost,
    nor one the core calls with the owner's text (`control-eval-register`, evaluators);
    the expression register sends text only to the owner's `control-eval-register`.
- **Alternatives:** filling the package in on the host from the invoke (the context that
  was stale in every finding); marking only the known holes (the pass showed the default
  itself was the hole); refusing every request with no package (breaks the owner's own
  commands, whose invoke proves them).
- **Tested** through the boundaries, with a harness for later tests
  (`tests/integration/src/boundary.rs`: a guarded package in the real owner's runtime,
  by `--package` or `#:load-path`; remote control's socket):
  `lisp-host/src/host.rs::principal_tests::in_the_owners_runtime_only_a_proven_request_is_the_owners`,
  `::a_query_for_an_invoke_that_has_ended_is_refused`,
  `::a_missing_list_of_init_files_allows_only_the_owners_code`,
  `::a_guarded_packages_find_file_preview_reads_nothing_it_may_not`,
  `::a_guarded_package_takes_no_name_a_removal_freed`,
  `tests/integration/tests/boundary.rs::a_guarded_packages_hook_and_timer_in_the_owners_runtime_act_as_the_package`,
  `::a_load_path_packages_hook_acts_as_the_package`,
  `::a_remote_eval_past_its_budget_is_still_remote_controls`,
  `::a_helia_command_remote_control_ran_does_not_wait_for_trust`.

## SEC-0167 The chain: a request is held to every principal whose code it runs through

- **Date:** 2026-11-25
- **Context:** spec/security/principals.md D31 to D41 (the tenth pass). The inversion
  (SEC-0166) decided one principal per request. When principal A runs principal B's code
  (a command, a library function, a hook function B registered) that one principal was
  whichever was named last, so one borrowed the other's grants: a guarded package ran the
  owner's command and had its programs started as the owner (D32); package P ran package
  Q's command and used Q's grants with P's arguments (D34); and work the owner's code left
  while it ran for P (a timer, a hook function, a process callback, a thread, advice) ran
  later as the owner (D31, D39).
- **Decision:** every request is made in a *chain*: the principals whose code it runs
  through, the owner being no link at all.
  - A request is allowed only when it would be allowed to every principal of its chain
    (the intersection): native commands are checked for each (`principal_may_run`), and so
    are page reads and programs (`ProcessAccess::set_chain`). The owner's rights are
    reached only when every link is the owner.
  - The host keeps each invoke's chain (`Live::chain`): a command run by `run-command`
    adds the caller's chain to its own. `LispHost::chain_of` gives a request's principal
    (`principal_of`, as before) and the rest of its chain, and `Editor::with_chain` holds
    the core to it while the request is served. `process-start` is decided there too (R60).
  - Work left behind keeps the chain it was made in (protocol 22): `invoke` tells the
    runtime its chain; the runtime's `current-chain` is kept by hook functions (timers
    are hook functions), process callbacks and advice, and inherited by threads; a request
    made in a chain is preceded by a `chain` notification, and in the owner's runtime the
    owner's code in a chain acts for its first principal. In the sandbox a `chain` only
    adds to what holds a request.
  - The owner's Lisp commands run for another principal only with a `command` grant
    (`use-package`'s `#:grants ((command "NAME"))`, or his answer to the question a
    refusal asks); an evaluating command never (R61).
  - `(unknown)` holds nothing: it is never asked about, a grant to it is neither kept nor
    used, and it defines no command (but the runtime's `run-mode-body`) or mode (R63).
  - A buffer is shown from `create-buffer` only for the owner's code or a principal's own
    command (R64); `create-buffer` names its package (protocol 22).
- **Alternatives:** a `#:callable-by` keyword on `define-command` (a protocol field for
  what the grant system already says, and invisible to `list-grants`); keeping one
  principal and adding the invoke's as a second check only for programs (D34 and D39 stay
  open); carrying the chain in every request kind's own field (a field in each of a dozen
  messages, where one notification before the request does it).
- **Tested** through the boundaries:
  `lisp-host/src/boundary_tests.rs::a_program_is_started_for_the_requests_principal`,
  `::a_guarded_function_in_the_owners_command_starts_programs_as_itself`,
  `::a_chain_of_two_guarded_packages_is_held_to_both`,
  `::a_guarded_package_runs_the_owners_lisp_commands_only_when_allowed`,
  `::unknown_holds_nothing`,
  `::a_request_naming_an_ended_invoke_is_refused_whatever_its_kind`,
  `::a_guarded_elisp_package_takes_over_no_setting`,
  `tests/integration/tests/boundary.rs::a_guarded_package_starts_no_program_through_the_owners_command`,
  `::work_the_owners_code_leaves_in_a_guarded_chain_keeps_the_chain`,
  `::a_guarded_packages_timer_shows_no_buffer`.

## SEC-0168 The permission model moves to identity by connection and by object

- **Date:** 2026-11-25
- **Context:** passes 8 to 10 each found holes in how edom decides who is asking; the review
  (docs/design/permission-model-review.md) found the model ambient at its root: the principal
  is reconstructed from context at each boundary, and written by a process that also runs the
  code being judged.
- **Decision:** adopt the review's staged plan: (1) one principal per connection — the owner's
  runtime runs only his code; (2) a runtime per package holding powers; (3) a typed principal
  in the core with an owner proof only front-end input and the owner's connection can mint;
  (4) handles for files, programs, pages and the owner's commands and settings. The owner's
  answers (2026-11-25): libraries his own Elisp calls directly run as him once he approves
  that exact version (a changed version asks again); each package with powers gets its own
  sandboxed runtime, with a setting capping how many run at once; picking a file in a
  package's prompt grants that one file (powerbox); remote control's `eval` moves to its own
  restricted runtime and stays off by default; a program grant's question says plainly what
  the program can do (e.g. `git` can run any code as the owner).
- **Alternatives:** keep hardening the current model (each pass keeps finding holes); full
  capability tokens for everything (breaks Elisp's name-based conventions for little gain).

## SEC-0169 Step 1 built: one principal per connection

- **Date:** 2026-11-25
- **Context:** SEC-0168's step 1 (docs/design/permission-model-review.md §5.1): the owner's
  runtime held guarded code (`#:load-path` packages, `elisp-package` libraries, `--package`
  files without a sandbox, remote control's `eval`), so the name a request carried was
  written by a process that also ran the code being judged, and was only as good as
  Racket's in-process guard.
- **Decision (as built):**
  - **The principal is the connection's** (spec/security/principals.md#R69). The host
    refuses, before serving it, any request from the owner's runtime that names a package
    which would be a guarded principal (`refused_by_connection`); every other request on
    that connection is the owner's, held to another principal only by the host's own record
    of an invoke that principal began, or by a `chain` the owner's code sends to hold itself
    to less. `principal_of`'s steps that read a name in the owner's runtime are gone; the
    sandbox's are as before; remote control's eval runtime is `remote-control`, always.
  - **No guarded code with the owner** (R70). The host never passes the owner's runtime a
    `--package` file and refuses to start it with one; the runtime, when not
    `--sandboxed`, refuses one. A session with `--package` files and no sandbox loads
    none and says so. `load-package` reaches the owner's runtime only for a package whose
    content the owner approved; every other package of the store or of a `#:load-path`
    goes to the sandbox, a `#:load-path` package's files copied (digest by digest) into
    the sandbox's data directory, `load-path/NAME`, since the sandbox does not read the
    owner's directories. The loads wait until the approvals file is read.
  - **Owner libraries, approved by content** (R72): `core/src/library_approval.rs`. The
    content hash is the package store's listing hash, so a directory approved is the same
    content the store trusts. Protocol 23's `library-approval` query, sent by
    `elisp-package` in the owner's runtime, is answered `(NAME ((FILE SHA) ...))` once the
    owner has said yes in an owner-only question ("Run the Elisp library dash 2.19.1 as
    you, with all your rights? ~/x/dash.el, sha256:..."), or refused `not-approved` with a
    message naming `approve-library`. The reply may come after other replies: the host
    parks the query and, while the init files load, ends the handshake so the window opens
    and the question can be asked (as an init file's prompt does, decision 0094). The
    runtime loads the library unguarded under NAME (its resolved path), an owner package,
    and checks each file it reads against the digests. Approvals are kept in
    `owner-libraries` beside the trust file, sealed from the first write, merged with
    another edom's writes, backed up, moved aside when unreadable, with unknown lines kept.
    Commands: `approve-library`, `unapprove-library` (owner-only), `list-approved-libraries`.
  - **Remote control's eval has its own runtime** (R71): `Role::Eval`, ids from 2^41, a
    third side of the session's queues, sandboxed with a data directory beside the
    sandbox's, `--sandboxed --remote-eval`, loading only `init/remote-control` once
    `ready` is sent. Started at the first `eval` request the core produces (which it does
    only when `eval` is in `remote-control-methods`, off by default); the request waits for
    it. Its connection may define only `remote-control-eval` and may not bind, subscribe,
    advise or declare anything. `remote-control-answer` from it is the plumbing's (the
    nonce holds it). The owner's runtime no longer loads `init/remote-control`.
- **What the owner notices:** nothing with his configuration (native packages only,
  remote control limited to `open`): no question, no new process. An init file that
  `elisp-package`s a library asks once per library content; `#:load-path` packages run
  in the sandbox unless approved; remote `eval`, if he turns it on, starts a second
  sandboxed process at its first use (about 140 MiB, SEC-0150's measurement) and reaches
  no network or files through `remote-control-grants` (principals D43, until step 2).
- **Closes:** principals D15; moot in the owner's runtime: principals D26, D31, D39, broker
  D39 and R78, and the decisions SEC-0084, SEC-0092, SEC-0105, SEC-0148; D34's guard half.
  New: principals D42 (program grants are a file's, not the owner's), D43 (eval's network
  and file capabilities wait for step 2).
- **Alternatives:** a guarded load path in the owner's runtime for libraries not
  approved (what step 1 removes); approving by name and version (a changed file would
  run unasked); keeping approvals in the grants file as `code` grants (the owner asked
  for a file of their own, like the trust file); starting remote eval's runtime when
  `eval` is enabled rather than at its first use (a 140 MiB process for a method seldom
  used); one runtime for remote eval and the sandbox (a client's code beside fetched
  packages, which may hold grants).
- **Tested** through the boundaries, the new ones seen failing on main first:
  `lisp-host/src/connection_matrix_tests.rs` (63 cells of sender × request kind × path
  against an `expected` that takes no path, and the unreachable cells refused by
  construction), `lisp-host/src/host.rs::principal_tests::in_the_owners_runtime_only_a_proven_request_is_the_owners`,
  `tests/integration/tests/boundary.rs::the_owners_runtime_loads_no_guarded_package`,
  `::a_load_path_package_runs_in_the_sandbox_unless_approved`,
  `::remote_eval_runs_in_a_sandboxed_runtime_of_its_own`,
  `::an_init_files_library_runs_as_the_owner_only_once_approved`,
  `lisp/runtime/tests/main-test.rkt` "the owner's runtime loads no --package file",
  `core/src/library_approval.rs::tests`.

## SEC-0170 Step 2 built: a sandboxed runtime per package with powers

- **Date:** 2026-11-26
- **Context:** SEC-0168's step 2 (docs/design/permission-model-review.md §5.1, invariant
  P11) and the owner's answer that each package with powers gets its own sandboxed runtime,
  with a setting capping how many run at once. After step 1 the sandbox still held every
  fetched package: the name a request carried there was written by a process that also ran
  every other fetched package's code, so an escape of the in-process guard could sign as a
  sibling and use its program, file or page grant (broker D27); and a `net` grant meant
  nothing there, Seatbelt refusing the network with no brokered path (broker D26,
  principals D43 for remote `eval`).
- **Decision (as built):**
  - **What a power is.** A `process`, `file`, `net` or `page` grant (`GrantKind::is_power`),
    for good or for one use, or such a kind named in the package's `#:grants`; `code` and
    `command` grants are not powers (a command grant runs an owner's command held to the
    package's rights by the chain).
  - **Placement** (spec/security/principals.md#R73, `lisp-host/src/session.rs::homes`):
    decided when the package loads. A package with powers runs in a sandboxed runtime of
    its own (`Role::Powered(slot)`), with a data directory of its own beside the sandbox's
    (`sandbox-pkg-NAME-DIGEST`) and 2^36 ids from 2^42 + slot × 2^36, a slot never given
    twice in a session. Packages without powers share the one sandbox. The packages a
    package with powers needs load in its runtime too, as its code; each is itself where
    it would be on its own. An approved library runs as the owner (R72).
  - **Connection identity.** On a powered runtime's connection every request is its
    package's (`LispHost::floor`, `principal_of`); naming any package it does not hold is
    refused `effect-denied` before it is served (`refused_by_connection`). The live
    invoke's principal and chain hold it to less (R62).
  - **Nothing held while shared** (P11): `Grants::set_shared` marks the packages placed in
    the shared runtime; `take`, `allows` and `net_hosts` refuse them every power. A power
    granted to one while it shares is said ("moves to a sandboxed runtime of its own when
    it next loads (restart-lisp)") and used from its next load; the owner is not asked
    again for what it holds.
  - **The cap** (R74): `sandbox-max-runtimes`, an integer setting of the core, default 4.
    Past it a package with powers waits to load, said once, and starts when a runtime ends
    or the setting is raised (checked at every pump). Chosen over stopping the least
    recently used idle runtime: stopping one throws away its hooks, timers, advice,
    processes and state, which edom cannot restore behind the package's back (its handler
    ids would have to be forgotten and its `#:config` run again), so "restarted on demand"
    would be a reload the owner did not ask for; waiting is visible and loses nothing.
    Never shared to fit.
  - **Lazy start** (SEC-0157 kept): a powered runtime starts at its package's first load,
    connecting off the editor's thread; `--package` files are placed once the owner's
    runtime is ready (which of them holds powers is the editor's to say), so their
    runtimes are no longer spawned beside the owner's (the shared one's start with
    `--package` files moves from about 500 to 660 ms after the session's start; the owner's
    `ready`, what precedes the first frame, is unchanged; the app passes no `--package`).
    A configuration of native packages starts none.
  - **Routing** (`lisp-host/src/route.rs`): the queues are kept per runtime in a map (the
    fixed three became any number); hooks' runs, timers and prompts' answers by the id
    base, process output by who started the process, grants and package settings by who
    holds the package, invokes by who defined the command; `run-command` across runtimes
    forwarded and answered as before; a runtime's end cancels what it asked the others to
    run and is said once. Every sandboxed runtime serves in what is left of the one pump
    slice, each at most half of it (runtime R105).
  - **Brokered network** (protocol 24, broker R79): the request `net`, control Lisp's
    `fetch-url`, fetched by the core with `GET` through `NetAccess::fetch_as` as the new
    `NetPrincipal::Package`, allowed only for hosts every principal of the chain holds a
    `net` grant for (or the network whole: remote control's `network`), each redirect
    checked, off the editor's thread, at most 8 at once per runtime, the body up to 4 MiB as
    Latin-1. This closes broker D26 and the network half of principals D43 (remote `eval`
    reaches the network under `remote-control-grants`).
- **What the owner notices:** nothing with his configuration (native packages only, no
  `--package`, remote control limited to `open`): no new process, no question, no message.
  A fetched package with a program, file, network or page grant would start in a process of
  its own at its first load (about 136 MiB, measured, and a quarter to half a second off
  the editor's thread), at most four at once by default; one more waits and says so. A
  grant given to a package that shares the sandbox is said to take effect at its next
  load.
- **Closes:** broker D27 for what is worth taking (packages with powers are alone; the
  shared ones hold none), broker D26, principals D43's network half. New: principals D44
  (an Elisp package's file grant is refused by the in-process guard of a sandboxed runtime,
  before step 2 as after, found by the end-to-end test), D45 (a power granted while shared
  waits for the next load), D46 (a library of a package with powers loads twice).
- **Alternatives:** stopping the least recently used idle runtime past the cap (see above);
  asking the owner past the cap (a question for something he cannot judge at that moment,
  and a package that loads during start-up would ask before the window); moving a package
  that gains a power at once (restarts the shared runtime under the others); one runtime
  per guarded package, powers or not (about 136 MiB each for packages that only edit
  text); keeping `--package` files beside the owner's runtime at start (needs the grants
  before the editor exists); brokered `exchange` with methods and headers (only `GET` is
  needed so far; `NetAccess::exchange_as` is there when a package needs more).
- **Tested** through the boundaries, the new matrix cells seen failing with the old
  placement first: `lisp-host/src/connection_matrix_tests.rs` (133 cells, 15 senders ×
  5 kinds × 2 paths, with A and B in runtimes of their own and the shared sandbox; with
  every package in one sandbox and nothing held as shared, 3 cells fail: the shared
  sandbox naming a sibling with a program grant from a hook's run, and a package granted a
  program while it shares, from its invoke and a hook's run), `::the_unreachable_cells_are_refused_by_construction`,
  `lisp-host/src/host.rs::net_tests`, `lisp-host/src/session.rs::tests::a_package_granted_a_power_loads_alone_next_time`,
  `core/src/grants.rs::tests::a_package_sharing_a_runtime_holds_no_power`,
  `lisp-host/src/route.rs::tests`,
  `tests/integration/tests/sandbox.rs::each_package_with_powers_runs_in_a_runtime_of_its_own`,
  `::past_the_cap_a_package_with_powers_waits_and_says_so`,
  `tests/integration/tests/boundary.rs::a_package_cannot_use_a_siblings_grant_through_its_functions`.

## SEC-0171 Step 3 built: a typed principal in the core

- **Date:** 2026-11-26
- **Context:** SEC-0168's step 3 (docs/design/permission-model-review.md §5.1, invariants
  P3, P4, P5, P7, P9, P12). After steps 1 and 2 a request's principal is a fact of its
  connection, but inside the core "who acts" was still `Option<String>` with `None` the
  owner: an absence granted everything, 47 reads of the ambient principal across 20 files
  decided, and every deferred piece of work had to remember to copy it. Remote control's
  "serving" was a window around the session's call, and whether a key was the owner's was
  inferred from who acted when it arrived (grants-trust R48 unbuilt).
- **Decision (as built):**
  - **`Principal`** (`core/src/principal/who.rs`): `Owner(OwnerProof)`, `Core(&str)`
    (edom by itself, the state between requests: `Principal::EDOM`), `Package(name)`,
    `RemoteControl(Option<serial>)`, `Page(origin)`, `Unknown` (no grant name, P9).
    `Editor::acting` is one, never `None`; `with_principal` always sets it.
  - **`OwnerProof`**: made by the front end's input events in one module (a private
    constructor: `handle_key`, `run_command`, `menu_command` when no request is served),
    with the event and the instant it was read; and by `OwnerProof::owner_runtime`, which
    only the Lisp host calls (`core/tests/owner_proof.rs` checks the workspace). Work read
    again carries `OwnerProof::replayed`: still the owner, no longer an event.
  - **Deferred work** records a `Principal` with no default: prompts, lazy calls, keymap
    waits and their replay keys, mode bodies, macro playbacks and the keys held while
    they play, `.` and `:normal` replays, timers, the invocation handed to the host
    (`RemoteInvocation::principal`, the host's `Live::started_by`), helia's command
    waiting for trust (package API 30: `Ed::principal`, `Ed::run_command_as`), the
    preview's visit. auto-revert and the edit server act as `Core`.
  - **Remote control** is `RemoteControl(Some(serial))` while the session serves its
    request (`remote_control_serve`); `approved` and `cancel` read the serial carried
    (D12). A held buffer `open` made current stays held through a key read sooner than
    the question delay after (remote-control D28).
  - **`Editor::decide(&Request, RequestKind)`** (`core/src/principal/decide.rs`): one
    exhaustive match over 20 kinds; every gate that read the acting principal to allow
    something calls it; `acting_principal`, `deferred_principal` and `acting_links` are
    removed.
  - **P12**: trust, grants, quitting, restarting, reloading, restoring and clearing need
    an `Owner` whose proof a front-end event made, at any depth below it. The owner's
    runtime alone (an init file, a hook, a timer) may ask (`use-package-declare`), not
    answer. Answering a question only the owner answers needs a key typed now (R48).
  - **D30** settled for the code (minibuffer R90): R28 now refuses `point` and
    `point-max` of a concealed buffer too.
- **For the owner:** nothing visible. His config in `~/dotfiles/edom` binds
  `reload-init` and `restart-edom` to keys, which are front-end events; it calls no
  owner-only command from Lisp outside a key. `just test` passes with
  `EDOM_OWNER_CONFIG` set. A buffer remote control's `open` brought forward is no longer
  released by a key he typed within half a second of it appearing.
- **Closes:** principals D12, D30, R49's remaining paths (helia's rerun, the preview's
  visit, the keymap wait's replay); remote-control D28; grants-trust R48. New: principals
  D47 (the host's own fields are still names, converted at the boundary), D48 (the
  front-end entries mint a proof only between requests: a rule of use), D49 (`open`'s
  visit is edom's own, held). Not closed: D42 (a program grant is a file's of the owner's,
  not the owner's as a whole), which is the choke point's and goes to step 4.
- **Alternatives:** an `Option<Principal>` between requests (an absence again; rejected
  for `Core`, which is not the owner and fails P12); a `TerminalProgram` principal for
  the edit server (its visits are held and run nothing; `Core` says it, and step 4's
  handles will name it if it ever acts); passing the principal as an argument through
  every command handler (hundreds of signatures for what the entry already sets; the
  review's design keeps `acting`, typed, read only by `decide`); a `decide(&self)` that
  returns effects to apply (grant questions, the prompt count): smaller, but the gates
  that ask the owner would split in two.
- **Tested:** `core/tests/decide_matrix.rs`: 12 principals × 16 request kinds against an
  `expected(principal, kind)` that takes no path (P5), then 5 paths (directly, a key, a
  prompt's action, a lazy call, remote control's request) delivering each principal and
  the same decisions for what they deliver; a mode body read again; only a key typed now
  answers the owner's question; nobody is granted nothing.
  `core/tests/owner_proof.rs` (the one door). `core/tests/principals.rs::a_key_typed_ahead_of_an_open_does_not_take_the_hold`,
  seen failing on `94b72efc` ("a key read at once took the hold"). The connection matrix
  (`lisp-host/src/connection_matrix_tests.rs`) now expects P12: the owner's runtime may
  not revoke a grant from a hook's run (its two cells allowed on `94b72efc`).

## SEC-0172 Step 4 built: handles for high-value objects

- **Date:** 2026-11-26
- **Context:** SEC-0168's step 4 (docs/design/permission-model-review.md §5.1, invariant
  P8) and the owner's answers: picking a file in a package's prompt grants that one file;
  a program question says plainly what the program can do. After step 3 the principal is
  typed and decided in one place, but the high-value objects were still reached by name:
  the broker checked a file's resolved path and then opened it by name again (principals
  D6, D38), a page's site came from the page script's report, a program grant was a file's
  of the owner's (D42), a `command` grant and a setting were whoever's name matched at the
  time, a sandboxed package's granted files were refused by the in-process guard before
  the broker was asked (D44), and native packages held the whole broker, grants included.
- **Decision (as built):**
  - **Directory handles** (broker R80, R81). A `file` grant's directory is opened once at
    its first use, as a descriptor (`edom_terminal::dirfd::DirFd`, on rustix, already the
    terminal crate's; no new dependency), kept by the grant in `Grants` and closed when the
    grant is taken back. The file worker still resolves the path and checks the grant
    (R75, R76), then makes the request below that descriptor, name by name with
    `O_NOFOLLOW`: a link on the way or at the name is refused, writes go through a
    temporary file and `renameat`, a rename or copy that must not replace uses
    `RENAME_EXCL`/`O_EXCL`. A file system without descriptors holds the path.
  - **The broker decides granted files in a sandbox** (broker R82, P10). The in-process
    guard's refusal inside a brokered access defers to the core (`exn:fail:guard-refused`,
    `current-file-refusal-deferred`) instead of asking itself; control Lisp's
    `insert-file-contents` and `directory-files` go the same way, so remote `eval` reads
    files under its `files` capability (D43's files half).
  - **Powerbox** (grants-trust R58). A file prompt a guarded package opens
    (`read-file-name`; `#:to-write #t`, protocol 25's kind `file-for-writing`) grants the
    file the owner picks, by his key, click or menu read at least the question delay after
    the prompt appeared, to that package for the session: to read, and to write if asked;
    by a handle on its directory and its name; shown in `list-grants`, taken back by
    `revoke-grant`, never kept in the grants file. It holds for a package that shares the
    sandbox and whatever its declaration says.
  - **Programs** (principals R83, grants-trust R56, R57). A program request from a runtime
    is decided by `decide`'s `StartProgram` for the typed principal and chain: the owner's
    code holds every program (D42; `process::Principal::Owner` at the choke point, trust
    still checked); a guarded principal needs a grant covering the program with its
    arguments. A grant may name them: `(process "git" #:args ("status" ...))`, `_` one
    argument, `...` any further, kept as `git #:args ("status" ...)`. The question says
    "git can run any program as you." (shells, interpreters, build tools, version control
    and command runners), "Even so, ..." for a narrowed grant, "PROGRAM runs as you, with
    all your rights." for the rest.
  - **Pages** (browser-security R55). A page keeps the URL its document was committed
    from (the navigation delegate's `didCommitNavigation`, or the response edom fetched);
    the `page` grant is decided on its host, never on the script's `meta` report.
  - **Commands and settings** (principals R84, R85). A `command` grant is a handle on the
    owner's command as the file that defined it at the grant's first use; another file's
    definition of the name takes the grant back and asks again. A setting is its maker's:
    a reload leaves the owner's settings to be defined again, and a guarded file that
    defines one first is refused (found while writing this step: before, a guarded Elisp
    library loading after `reload-init` became the definer of the owner's setting and was
    answered its value).
  - **Native packages** (api R49, API 31). `Ed::broker()` and `edom_api::broker` go;
    `Ed::files`, `net`, `processes`, `secrets`, `trust`, `waker`, `may_run` lend one
    capability each, never the grants; the facade test forbids `broker()`, `Broker`, the
    grants and `NetPrincipal::Owner` in packages.
- **What the owner notices:** with his configuration nothing on screen changes (no
  package of his uses Lisp files or programs through the broker). An init file of his
  that starts a program with `start-process` now starts it without the once-per-file
  question it used to ask (guide 07 says so). A fetched package's program question says
  what the program can do. A package's "File: " prompt answered with his keys gives that
  package that one file, said in the echo area ("P may read FILE (you picked it;
  revoke-grant)"). A file under a granted directory that is a symbolic link is refused to
  the package (a link inside the directory to another file inside it still works, being
  resolved at the check).
- **Closes:** principals D42, D44, D43's files half; D6 for brokered requests (R32's native
  file commands a guarded principal runs remain: D6 narrowed); a setting takeover after a
  reload (R84). New: principals D50 (a pick in the shared sandbox is reachable by a sibling
  that escapes the guard), D51 (a pick lasts the session), D52 (network handles are still
  host names checked per fetch), D53 and api D10 (a native package names its own principal
  to the process facade).
- **Alternatives:** opening a granted directory at grant time (a directory not there yet,
  and fds held for grants never used); following links that stay inside the directory
  under the handle (WASI's choice; more code for a case the check already resolves);
  `O_NOFOLLOW_ANY` (macOS only); a pick valid for the invoke only (D51); asking the owner
  "allow P this file?" after the pick (a question for what he just did); a per-file
  program grant for the owner's code (the record D42 described, and no barrier, since his
  code can run any program without edom); command handles as tokens sent to the runtime
  (an Elisp package names commands by symbol; the core keeps the handle by the
  connection's principal, a c-list, which nothing on the wire can forge).
- **Tested** through the boundaries, seen failing on main first where the behaviour was
  new: `lisp-host/src/host.rs::sandbox_tests::a_link_swapped_under_a_handle_is_not_followed`
  (read the file outside), `::a_revoked_grants_handle_stops_working`,
  `core/src/fs/handle.rs::tests`, `terminal/src/dirfd.rs::tests`,
  `core/src/grants.rs::tests::a_file_grants_handle_is_its_packages_and_goes_with_the_grant`,
  `tests/integration/tests/boundary.rs::a_package_cannot_use_a_siblings_grant_through_its_functions`
  (waited for a write that never came), `::remote_eval_runs_in_a_sandboxed_runtime_of_its_own`
  (the guard refused despite the blanket grant),
  `core/tests/web_security.rs::a_page_grant_is_checked_against_the_committed_site_not_the_scripts_report`,
  `core/tests/grants.rs::a_programs_question_says_what_the_program_can_do`,
  `::a_program_grant_with_arguments_runs_only_what_its_pattern_matches`,
  `::a_file_the_owner_picks_in_a_packages_prompt_is_granted_to_it`,
  `lisp-host/src/boundary_tests.rs::a_reload_opens_no_owners_setting_to_a_guarded_library`
  (answered the owner's value), `::a_command_grant_is_a_handle_on_the_definition_it_was_used_on`
  (ran the other file's command), the connection matrix (4 owner `StartProgram` cells
  failed before; a `ReadAsFile` kind added, 162 cells) and the decide matrix (three handle
  kinds), `packages/api/tests/facade.rs::packages_get_one_facade_per_capability_and_never_the_broker`.


## SEC-0173 The eleventh pass's findings fixed: placement, the powerbox, code-running files

- **Date:** 2026-11-27
- **Context:** the eleventh hardening pass attacked the new permission model invariant by
  invariant (spec/security/principals.md D54 to D63, grants-trust D25 to D27, broker D41 to
  D47, browser-security D47 and D48, api D11, remote-control D39). Three were serious: a
  package with powers loaded as a copy in the shared sandbox kept its powers there (D54);
  the powerbox granted a package's hidden `default` (D25); a `file` grant on a trusted
  repository let a package write `.git/config`, which the owner's tools then run (D26).
- **Decision (as built):**
  - **A copy is not the package** (principals R87). The packages a package of the shared
    sandbox needs still load there, as its code, but a package with powers held there only
    as a copy is never among the names the shared host accepts: its requests are made for
    the invoke's principal (`(unknown)` in a hook's run), its `define-command`s are refused,
    and it is sent no grants. A dependent reaches the package's powers only by running its
    commands, which go to the package's own runtime. Chosen over refusing the dependent
    (magit's extensions could not load) and over placing it with the package (it would act
    as the package).
  - **A pick is what the input showed** (grants-trust R59). RET on a file prompt left as it
    started still answers the package's `default`, as Emacs does, but picks nothing; a
    prompt asked again after "[No match]" keeps no default; the prompt says, after the
    package's label, "(gets the file you pick in DIR to read and write)".
  - **Code-running files** (broker R83, grants-trust R60). A handle refuses writes into
    `.git`, `.jj` or `.hg` below a granted directory unless the grant names that directory
    itself; a `file` question for a trusted directory, one below or above a trusted one, or
    one holding a repository or a build file says the package could change code edom runs
    as the owner there. Build files themselves stay writable under the grant: the question
    is the place to say so, since a refusal of `Makefile` would break editing packages for
    projects.
  - **The broker.** No runtime's template reads another's `--package` directories, and a
    `--package` file in the home directory or above it does not load (D41, in part; the
    copy R85 asks for would change the name grants are kept under). The shared sandbox's
    guard is sent no grant the core holds inert (D42). A handle closed by a revoke refuses
    the job checked before it (D45). A granted directory is opened name by name from `/`
    with `O_NOFOLLOW`, and a file with more than one name is not read (D46). A guarded
    program with no directory is held to trust of edom's working directory, the root
    excepted (D47). A package's fetch connects only to public addresses, through a
    resolver `ureq` asks at every connection, unless its grant names the local host or
    address (D44, principals D52).
  - **Pages** (browser-security R56, R57). No principal but the owner reads a page between
    a commit and the snapshot of its new document; a `page` grant names scheme and port,
    the bare host meaning `https` on the default port as grants were kept before.
  - **Principals.** An approved library's directory is registered for good and every later
    read in it is held to the approved digests (D62, in part: a relative `load` against the
    current directory stays, for a change of its own). A prompt keeps the chain of the
    request that opened it, for its action and its preview (D55, in part: lazy calls,
    keymap waits and mode bodies do not yet). `Ed::run_command_as` replays the owner's
    proof (D58, in part). Principals' names are no package's (D61). Three refusals read as
    sentences again (D63).
  - **Programs** (grants-trust R61). Every program but a short list known to run no other
    is asked about as one that can run any program, compared case-insensitively (D27).
  - **The facade lint** (api R50) refuses another principal by any spelling: aliases,
    globs, brace imports of `Owner` or `Lisp`, `owner_runtime` (D11, in part: the type
    guarantee is not built).
  - **Remote control's command grants** are handles on the definition (D39, in part: not
    yet decided by `Editor::decide`).
- **What the owner notices:** with his configuration (native packages, no `--package`),
  nothing. A package's file prompt now starts "[P] (gets the file you pick in DIR to read
  and write)", and RET on its untouched input gives the package nothing. A file grant
  question for one of his repositories says the package could change code edom runs as
  him. A program question says "can run any program" for nearly every program. A fetched
  package granted its own domain can no longer reach his machine's or network's services
  through it. Starting edom from a terminal in an untrusted directory makes a guarded
  package's programs without a directory ask for trust of that directory.
- **Not done:** principals D56 (an answer timed by when the key was read), D57 (gates
  outside `decide`), D59 (`--script` keys carry a front-end proof), D60 (the owner proof's
  check is a text search); the parts of D41, D55, D58, D62, D11 and D39 above.
- **Alternatives:** for D54, refusing a powerless package that needs a powered one, or
  loading it in the powered runtime (it would act with those powers); for D25, asking
  "allow P this file?" after a pick (a question for what he just did); for D26, refusing
  every build file (packages that edit projects could not save); for D44, a check of the
  resolved address before the fetch (the address connected to can differ: rebinding);
  for D47, running a guarded program with no directory in `/` (changes where a package's
  programs run, silently).
- **Tested** through the boundaries, each seen failing on main first:
  `lisp-host/src/connection_matrix_tests.rs::a_copy_of_a_package_with_powers_in_the_shared_sandbox_is_not_that_package`,
  `::the_guard_of_the_shared_sandbox_is_sent_no_power`,
  `lisp-host/src/boundary_tests.rs::a_pick_grants_only_what_the_input_showed`,
  `::a_program_started_with_no_directory_runs_only_where_the_owner_trusts`,
  `::a_prompt_opened_in_a_chain_is_accepted_in_that_chain`, `::refusals_read_as_sentences`,
  `lisp-host/src/host.rs::sandbox_tests::version_controls_metadata_is_not_a_granted_file`,
  `::a_file_question_near_code_edom_runs_says_so`,
  `::a_grant_taken_back_after_the_check_stops_the_job`,
  `::net_tests::a_granted_host_that_resolves_to_the_local_network_is_not_reached`,
  `lisp-host/src/session.rs::tests::a_runtime_reads_only_its_own_package_files`,
  `terminal/src/dirfd.rs::tests::no_link_on_the_way_and_no_second_name_is_followed`,
  `core/tests/web_security.rs::a_page_read_after_a_navigation_waits_for_the_new_document`,
  `::a_page_grant_names_its_scheme_and_port`,
  `core/tests/http.rs::the_real_transport_keeps_to_public_addresses_when_asked` (not seen
  failing: the method is new),
  `core/tests/grants.rs::a_program_edom_does_not_know_is_asked_about_as_one_that_runs_anything`,
  `core/tests/use_package.rs::the_names_of_principals_are_no_packages`,
  `core/src/remote_control.rs::tests::remote_controls_command_grant_is_a_handle_on_its_definition`,
  `packages/api/tests/api.rs::work_run_later_as_the_owner_holds_a_replayed_proof`,
  `packages/api/tests/facade.rs::the_principal_lint_sees_through_aliases_and_globs` (its
  fixtures are D11's bypasses, not run against the old lint),
  `tests/integration/tests/boundary.rs::an_approved_librarys_later_reads_are_checked_too`.

## SEC-0174 The eleventh pass's leftovers: proofs last their event, deferred work keeps its chain

- **Date:** 2026-11-27
- **Context:** SEC-0173 left parts of the eleventh pass's findings: principals D55 (deferred
  work kept a principal without its chain), D56 (an answer timed by when the key was
  handled), D57 (gates outside `decide`), D58 (a front-end proof outliving its event), D59
  (`--script`'s keys carried a front-end proof), D60 and api D11 (the facade's principal
  rule was a text search), D62 (a relative `load` tried the current directory), broker D41
  (`--package` copies), D44 (`exchange_as`), remote-control D39 (grants through `decide`).
- **Decision (as built):**
  - **A proof lasts its event** (principals R91). `Editor::run_command_as` replays the
    owner's proof; the front end's `run_command` and `menu_command` mint theirs at their
    call site. A Lisp invoke that goes to the background holds its key's proof read again.
    A scripted run's input (`Editor::set_scripted_input`, set by `ScriptRun`) is the
    owner's read again. Chosen over replaying in the host for every request after the
    first (the command's own prompts, answered by the next key, are still its event's).
  - **A proof says when it was read** (R89). The front end's read time goes with the key
    (`Engine::key_at` to `Session::key_at` to `Editor::handle_key_read_at`), on the editor's
    clock; the typed-ahead guard and `AnswerOwnerQuestion` compare it with the question's.
    A zero delay (a new editor) still guards nothing: headless tests and benches feed keys
    with old times.
  - **Deferred work keeps the request** (R88). `RemoteInvocation`, `LazyCall` and a due
    mode body carry the chain; an embark export keeps the prompt's; keys a keymap wait kept
    for a request in a chain are dropped, as a guarded principal's are, rather than read
    again outside it.
  - **The owner's-key effect is never another principal's** (R90, in part): off while a
    guarded principal acts; remote control's `command` grants are a `RequestKind`.
  - **The facade by type** (api R50): `edom_api` re-exports `Principal` alone of the
    principal module, a process `Principal` with only `Core`, a `NetPrincipal` with only
    `CoreHosts` and `CoreOrigin`, converted into the core's at the choke point. Packages
    depend on `edom-core` only for tests, so they cannot name what the facade does not.
  - **A relative `load`** looks in `load-path`, then beside the file loading, never in the
    current directory (R93). Dropping the current directory broke no store package here:
    their main files are loaded by absolute path and their own files through `load-path`.
  - **A package's exchange** keeps to public addresses as its fetch does (broker R84).
- **What the owner notices:** with his configuration, nothing. In the app a key he typed
  just before a question appeared no longer answers it even when edom was busy and handled
  it late; a background Lisp command of his can no longer run `trust-directory` or the
  other owner-only commands once it has gone to the background (he runs them from the key
  again); `edom-shell --script` scripts can no longer answer trust or grant questions unless
  started with the new `--script-answers`, which edom's windowed tests now pass (not run
  here: they open windows).
- **Not done:** broker D41's copy (a Racket `--package` file loads its siblings; a copy or
  a per-file rule breaks every multi-file package, and `--package` lists no files); D57's
  rest (the owner's-key flag is still set around a key rather than derived from the proof,
  since the proof does not tell a replayed key from a background invoke; the pick is
  granted outside `decide`; `Principal::Page` is not made); D58's rest (a Racket thread
  started in a foreground invoke and an approved library's call path still hold the
  invoke's proof while it runs in the foreground).
- **Alternatives:** for D41, copying the file's whole directory (what D41 is about) or
  asking packages to list their files (a new manifest for `--package`); for D57, a new
  proof origin for background work (a larger change to every replay site); for D60, a
  token type only the Lisp host can make (core cannot name the host's types; a cargo
  feature unifies across the workspace).
- **Tested** through the boundaries, each seen failing on main first unless said:
  `lisp/runtime/tests/owner-library-load-test.rkt` (the current directory's file ran as
  the owner), `core/src/net.rs::tests::a_packages_exchange_keeps_to_public_addresses`,
  `core/tests/http.rs::the_real_transport_keeps_to_public_addresses_when_asked` (extended,
  not seen failing),
  `core/tests/owner_proof.rs::work_the_core_runs_later_for_the_owner_holds_a_replayed_proof`,
  `lisp-host/src/boundary_tests.rs::a_background_invoke_does_not_keep_its_keys_proof`,
  `::a_lisp_command_the_core_starts_in_a_chain_is_invoked_in_that_chain`,
  `::a_guarded_packages_requests_are_not_the_owners_key`,
  `engine/tests/questions.rs::keys_read_before_a_question_do_not_answer_it_however_late_they_are_handled`,
  `shell/tests/script_keys.rs::a_scripts_keys_answer_no_question_only_the_owner_answers`,
  `::a_scripts_command_runs_no_command_kept_for_the_owners_key`,
  `core/tests/picker_actions.rs::an_exported_line_of_a_prompt_opened_in_a_chain_runs_in_that_chain`,
  `core/tests/hooks_modes.rs::a_minor_modes_body_is_the_rest_of_its_command` (extended;
  the field is new), the `compile_fail` examples of `edom_api::principal`, `::net` and
  `::process`,
  `tests/integration/tests/remote_control.rs::a_command_grant_is_a_handle_on_its_definition_through_the_socket`
  (not seen failing: the decision moved, its outcome did not).

## SEC-0175 The twelfth pass: edom's own browser layer, against a hostile page

- **Date:** 2026-11-28
- **Context:** before edom is shared, the owner asked that a hostile web page be able to do
  nothing more to him than it could in Safari: no bug in what edom adds around `WKWebView`
  (the page script and its channel, the mirror, HTTPS first, the network question, hints,
  extensions' tabs, downloads, names and prompts made from page text, logs). The pass
  attacked each as a page, a frame, an extension, a download and a URL from outside
  (`spec/web/browser-security.md`, twelfth pass, R58 to R74, D49 to D65).
- **Decision (as built):**
  - **A page's navigation is never edom's load** (R61, D51, the worst finding). HTTPS
    first told a page's upgraded navigation to its document only while the mirror was
    current and otherwise loaded it with `WebCommand::Open`, which WebKit sends as the
    owner's (`Sec-Fetch-Site: none`, `SameSite=Strict` cookies): a page navigating from an
    inline script during its load, or a window it opened, forged requests past `Strict`
    with no gesture. Now the `https:` URL waits for the snapshot (`upgrade_waiting`) and a
    new window with no document goes to `http:` as the page made it (WebKit upgrades the
    hosts it knows, as Safari does); `private` refuses it. Chosen over refusing every such
    navigation (pages that redirect from script during their load would break) and over
    letting every one go as `http:` (HTTPS first would lose the common case).
  - **The network question has no gaps a page or an extension chooses** (R60, R66, R67):
    a `blob:` document is of its inner origin, a page with no address reaches no local
    host, an extension's tab reaches one only with a pattern naming it, a public page's
    link opened in a new buffer is asked about, and back and forward lend the owner's
    load only to the entry they go to.
  - **The page's messages change only what the owner asked for** (R58, R59, R63): `moved`
    and `sel` answer only the owner's hint, yank or visual start, once; the script's
    address moves within the committed origin only.
  - **The page script believes WebKit** (R69, R74): `isTrusted` for `pageshow` and focus
    events, a field that can be seen for a click's keyboard, the document's own getters
    through `Document.prototype`, and a masked `contenteditable` counts as a secret's
    field.
  - **What the owner reads names its source first and whole** (R62, R64, R65, R68, R70):
    no page takes a `*name*` of edom's own buffers, extension names are cut, a download's
    question starts with its host, links from other applications lose their userinfo, an
    opaque frame is named by its page and asks no permission.
  - **What is kept is the owner's alone** (R71, R72, R73): downloads wait in `0700`
    directories never reached through a link, a private page's late messages stay out of
    `*Messages*`, a panic's record names no address.
- **What the owner will notice:** a download asks `From <host>, save <name> to:` (the host
  first); a page titled like `*grants*` is named `*grants* <host>`; a Command-click or `F`
  on a public page's link to his router or a local server asks `... wants to open ... on
  your network: y / n` as a page's own navigation there does; an extension that opens a
  tab on his network is refused unless he allowed that host for it by name; a page that
  sends itself to an `http:` address while it loads goes there a moment later (once its
  text has arrived) rather than at once; in a private window, a window a page opens on an
  `http:` address is refused. Nothing in his configuration changes.
- **Left, with their risk** (§10 of the spec): a Command-click's or `F`'s load is still
  edom's own, with `Strict` cookies, where Safari's is the page's (low: it needs his real
  click on that link; WebKit has no public way to open a view as a page's navigation); a
  PDF buffer's links are not asked about for the network (low); a page can draw its own
  top-layer element over hint labels (R8's check stands behind it; low); the extension
  popup can reach the mode line in a window shorter than about 650 pt (low: needs an
  installed signed extension and a short window); an extension's background page and
  popup get no local network rule list (D27, as Safari); sealing site data reads files by
  path after listing them, which a compromised WebKit storage process could race with a
  link (moderate, needs a WebKit compromise; `O_NOFOLLOW` and a check of what was opened
  are the fix); the mirror copies the text inside a masked `contenteditable` (low, edom's
  own memory); the second launch's hand-off checks no scheme on the server side (low,
  the owner's own processes).
- **Alternatives:** waiting a fixed time for a snapshot before falling back to edom's load
  (still a forged request after the wait); refusing names that begin with `*` (a page's
  title is the page's; the host appended keeps it readable).
- **Tested** through the boundaries the page uses, each seen failing on main first unless
  said: `core/tests/web_security.rs` (`a_page_cannot_start_hints_by_saying_a_hint_moved`,
  `a_pages_script_cannot_move_the_bar_to_another_site`,
  `a_page_cannot_make_its_upgraded_navigation_the_owners`,
  `a_blob_document_of_a_public_page_does_not_reach_the_network_unasked`,
  `a_page_cannot_take_the_name_of_an_edom_buffer_not_made_yet`,
  `a_page_cannot_fill_the_kill_ring_or_start_marks_unasked`,
  `a_downloads_name_cannot_say_where_it_comes_from`,
  `a_public_pages_link_opened_in_a_new_buffer_asks_before_the_network`,
  `going_back_lends_the_owners_load_only_to_the_entry_gone_to`,
  `a_frame_with_no_origin_is_named_by_its_page_and_gets_no_permission`,
  `a_private_download_copied_to_another_volume_leaves_no_name_in_messages`,
  `a_private_pages_failed_pdf_leaves_no_address_in_messages` (new API, not seen failing)),
  `core/tests/web_extensions.rs` (`an_extensions_tab_does_not_reach_the_owners_network`,
  `an_extensions_name_cannot_hide_what_it_asks_for`), `core/tests/system_open.rs`
  (`a_link_from_another_application_is_shown_without_its_user_name`),
  `webview/src/mac.rs::quarantine_tests::a_download_waits_where_only_the_owner_reads_it`,
  `shell/src/panics.rs::tests::a_panics_record_says_no_address`, and the invisible windowed
  tests `shell/tests/web.rs::a_page_cannot_flood_the_mirror_with_events_of_its_own` and
  `::a_page_cannot_hide_its_focused_secret_field_by_naming_a_form`, which run edom's script
  in WebKit against a page's own events and named elements. The click half of R69 is not
  tested: a click in a window that is never key focuses nothing.

## SEC-0176 The release review's findings fixed: one yes is every feature, later projects, panic records

- **Date:** 2026-11-28
- **Context:** the twelfth pass (the release review) found grants-trust D28 (a yes given
  for one narrow reason was a yes to every feature, and nothing said so), D29 (a root
  proposed wider than the file's project, `~` for a dotfiles repository, said nothing of
  its width), D30 (a trusted parent covered repositories cloned into it later), terminals
  D42 (libghostty-vt built `ReleaseFast`), shell D50 (a panic record held the message
  whole, which can quote buffer text) and LaTeX R35 (shell escape compared names, not
  where they lead). The owner also asked that Command-X not be `M-x` by default and that a
  distributed build not carry the build machine's paths.
- **Decision (as built):**
  - **The question says what a yes is** (grants-trust R62): after the reasons, "Trusting
    it lets all of these run its code: language servers, LaTeX builds, Agda, helia, git and
    jj, :! and terminal-run, and direnv once you allow it." A feature that first runs under
    a root's trust in a session, for a reason the answered question did not name, says
    once "SHOWN is trusted, so REASON" (its "would" read "can"). Roots the host or a test
    trusts through `Editor::trust_directory` say nothing. Chosen over trust per feature
    (every feature would ask again, and a yes still covers whatever the program it starts
    runs).
  - **A wide root says so** (R63): the home folder, above it, `/`, `/Volumes/NAME`,
    Downloads, Desktop, Documents and the temporary folders are named in the question,
    and `project` (the nearest project, else the asking directory, never a wide one) is
    the first answer, so `RET` trusts the least; the old answers are unchanged. A root
    above the asking file's nearest project offers `project` last. Chosen over proposing
    the nearer project outright (a repository's root is the right root for most files of
    it).
  - **Later projects are asked about** (R64): the trust file keeps, after a tab, when each
    root was trusted (wall time, seconds). A directory strictly below a root that holds
    `.jj`, `.git` or a project marker and whose birth time (`Metadata::created`, new) is
    later is not covered: `Trust::allows`, and so the choke point, refuse it, and the
    question asks about it as a root of its own, naming the root it is in. A file system
    without birth times covers as before. An entry with no time (an older edom's file) is
    taken as trusted when it is read and the file is written again at once, so what was
    there then stays covered and what comes after is asked about; the other choice,
    treating it as trusted at time zero, would ask again about every project the owner
    already trusted. Birth time, not ctime: a directory's ctime changes whenever an entry
    is added at its top, which would ask again about old projects all the time; the price
    is that a tool restoring creation times (Archive Utility, `ditto`) can make an
    unpacked project look old. "Trusted SHOWN" adds, for a root that is not itself a
    project, what that covers.
  - **libghostty-vt is built `ReleaseSafe`** (terminals R176): an error hostile output
    reaches stops edom instead of corrupting it. The cost is in docs/design/measurements.md.
  - **A panic record keeps a short first line** (shell R124): `record_message` keeps the
    first line of the message, text in double quotes, backquotes (but Rust's own code words)
    and a character's single quotes as `<hidden>`, at most 200 characters; then the site,
    the place and the backtrace. R37's message says the log can hold buffer text.
  - **Shell escape where the directory is** (LaTeX R35): `shell_escape_allowed` resolves
    the master's directory and the listed ones with `Trust::resolve`.
  - **Command-X is macOS's** (`cut-selection`): with nothing selected it says "Nothing
    selected". The old behaviour is the command `cut-selection-or-execute-extended-command`,
    bound by no default; in a terminal's insert state `s-x` is `cut-selection` too.
  - **Site data is sealed from the file listed** (browser-security R99, D90): each file is
    opened `O_NOFOLLOW | O_NONBLOCK` and sealed only if it is a regular file with one name
    and the listing's device and inode; a directory is gone into only if it is still the
    one listed. Chosen over walking by descriptor (`openat`, as `edom_terminal::dirfd`
    does): that needs `rustix` or `edom-terminal` in `edom-webview`, a new dependency; the
    narrow race left for directories makes the listings differ, and the seal is made again.
  - **A PDF's link to the local network is asked about** (browser-security R66, D57's
    rest): owner-only, `y` opens it, unless the PDF was downloaded from a local host.
  - **`just app-dist`** builds the bundle into `target/dist` with `--remap-path-prefix` of
    `$HOME` and the checkout, no debug information (the linker writes the object files'
    paths as they are; symbol names stay) and a `strings` check that fails the recipe on a
    path of the machine. `just app`, the local build, is unchanged. Help finds edom's
    sources at run time in a release build (`$EDOM_ROOT`, the checkout above the
    executable, the bundle's `Resources`) instead of the compiled-in `CARGO_MANIFEST_DIR`.
- **What the owner notices:** the trust question is longer and names every feature; when
  he trusts a repository for git and later opens a Rust file there, the echo area says
  rust-analyzer runs its build scripts there; a question about `~` (his home is a dotfiles
  repository) offers `project` first, and `RET` takes it; a repository he clones into a
  trusted directory, or a new git worktree under a trusted repository, is asked about once;
  his trust file is rewritten with times at the first start; `s-x` with nothing selected
  says "Nothing selected" until his `~/.edom` binds
  `cut-selection-or-execute-extended-command` again.
- **Not done:** R50's directory identity (a directory made again at a trusted path is
  still trusted); R64's "holds more than one project" warning for a root that is a project
  but holds others; a test of the other wide roots (by reading).
- **Tested** through the boundaries, each seen failing on main first (the R64 test with a trust file of the old format, which main reads) but `cut_or_m_x_is_a_command_an_init_file_binds` (the command was there): `core/tests/trust.rs`'s
  `a_yes_given_for_one_feature_says_it_is_every_feature`,
  `a_wide_root_is_said_and_the_project_alone_is_offered_first`,
  `a_project_made_under_a_trusted_directory_later_is_asked_about` (real directories and
  birth times), `trusting_a_directory_that_is_not_a_project_says_so`;
  `core/src/trust.rs::tests::the_file_keeps_when_each_root_was_trusted`;
  `shell/src/lib.rs::tests::a_panic_record_holds_no_text_the_panic_quoted` (the app's hook
  writing under a temporary HOME); `packages/latex/tests/latex.rs::shell_escape_follows_links_as_trust_does`
  (real links); `core/tests/command_keys.rs::cut_with_a_selection_and_nothing_without`,
  `::cut_or_m_x_is_a_command_an_init_file_binds`,
  `core/tests/web.rs::s_x_on_a_page_cuts_nothing_by_default`,
  `core/tests/pdf.rs::a_pdfs_link_to_the_local_network_is_asked_about`,
  `webview/src/sitedata.rs::tests::a_file_swapped_or_linked_in_after_the_listing_is_not_sealed`
  (the hard link through the real seal; the swaps through `open_listed`, added with it).

## SEC-0177 The thirteenth pass's findings fixed: redirects, blur, opacity, pace, windows, extensions

- **Date:** 2026-11-28
- **Context:** the thirteenth pass (spec/web/browser-security.md, R75 to R98, D66 to D89)
  attacked the twelfth pass's fixes. The goal stays: a hostile page can do no more than in
  Safari.
- **Decision (as built):**
  - **HTTPS first upgrades only what a document shown started, or the owner's own load**
    (R75, D66). A server's redirect to `http:`, and the first navigation of a view with
    nothing committed, go on over `http:` as WebKit sends them; in `private` they are
    refused (`A redirect to <url> over http: refused`). Chosen as Safari's behaviour:
    Safari upgrades below the page, keeping the initiator, which an embedding application
    cannot do from the navigation policy; the two ways edom has of re-issuing a navigation
    (telling the shown document, `WebCommand::Open`) each send it as somebody who did not
    start it. An interstitial on every redirect to `http:` (Safari's HTTPS-only mode) was
    rejected for HTTPS first's default: it breaks ordinary sites, and HTTPS-only is a
    setting Safari leaves off. WebKit's own upgrade of the hosts it knows (HSTS) still
    applies. A document that sends no snapshot (PDF, image, text) keeps a page's upgrade
    waiting at most 3 s after its commit, said when dropped; after that its links go as
    the page made them.
  - **A page's blur gives the owner's keys back only as his act** (R76, D67): the script
    says the owner left a field only after a trusted click outside it, edom's own blur,
    or WebKit's blur of the window; a field the page blurred is forgotten; `p` in normal
    state pastes only into the field the owner chose, Command-V in insert state into the
    focused field as in Safari. Chosen over refusing `p` while a page has focus (it is the
    owner's way back into the field after ESC).
  - **Near-transparent fields** (R77, D68): opacity through the ancestors and
    `filter: opacity()` under 0.1, clipped to nothing, or all colours transparent take no
    click's keyboard; a click from normal state is said, `Typing into <host>'s field`.
  - **Pace** (R78, D69): trusted `popstate` and `hashchange` only; one `focus` and one
    `meta` per 250 ms, the latest (a held focus message equal to the last is dropped
    unless a click made it, seen needed in the window: `g i` then ESC got the keyboard
    back); `web_poll` at most 256 messages and 4 ms a poll; 4 title renames a second.
  - **Downloads** name the page they began on (R79, D70); **folder uploads** say so,
    start at the downloads directory or the page's last folder, never send the home
    directory or above, and count the files (R84, D75).
  - **R21's yes** is the asking document's own navigation (`replace`), of one origin, and
    loads nothing once the page has moved on (R80, R81, D73, D74). A window or a
    Command-click's buffer is still opened as edom's load on the yes.
  - **No origin, no address** (R82, D71): a script's address is taken without an origin
    of the document's own only within the opener's origin; R21's source is the committed
    document.
  - **Windows** have no address until they commit (R96, D87), at most 5 in 10 s from a
    page (R93, D85); an open question closes with its document (R98, D89); the
    typed-ahead delay restarts with each key (R92, D84).
  - **Files**: a PDF's `file:` link is opened as a local path, refused if it reads remote
    (R83, D72); the extensions and permissions files are read with `open_new` (R89, D80);
    a capture takes only a main-frame PDF of either type (R97, D88).
  - **Extensions**: another team's is another extension (fresh identifier, no private
    pages, said; R85, D76); every site and loud permissions are never left to `and N
    more`, URLs named as the pattern a yes grants (R87, D78); names cut in every message,
    the popup chooser by identifier (R88, D79). Every address said is `shown_url`'s (R90).
- **Alternatives:** loading a Command-click's link as a window the page opens (an
  evaluation of `window.open`, so WebKit sends it as the page's) was not built: it changes
  how background tabs open and could not be checked without a key window.
- **What the owner notices:** a link that redirects to `http:` loads over `http:` (in a
  private page it is refused and said); a link in a PDF shown by WebKit that waits for
  nothing says after 3 s that it was dropped and works when followed again; when a page
  blurs his field he stays in insert state until ESC; `p` after the page blurred the field
  says nothing; clicking into a page's field from normal state says `Typing into <host>'s
  field`; a page renames its buffer at most 4 times a second; a window a page opens is
  named `about:blank of <host>` until its page arrives; a sixth window in 10 s is refused;
  a folder upload asks him to type the folder; the network question's yes reloads nothing
  when the page has moved on, and another port is asked again; an extension signed by
  another team asks to be enabled anew, without its old data, and private pages are asked
  again; an extensions file from before sealing (none expected) is not taken.
- **Not done:** R86 (`tabs.update` through R60, D77), R91 (the reader's local links, D83),
  R94 and R95 (D81's rest), D86 (the patch depth bound), and the Command-click half of
  D66. D82 is left, as harmless.
- **Tested** through the boundaries, each seen failing on main first (spec/web/browser-
  security.md §9, thirteenth pass fixes): the core's tests play the host's views; the
  page script's are windowed and invisible (`shell/tests/web.rs`); R97's is the host's
  `response_choice`.

## SEC-0178 The thirteenth pass's leftovers: a Command-click's tab is the page's navigation

- **Date:** 2026-11-28
- **Context:** SEC-0177 left the Command-click and `F` half of D66 (a link the owner opens
  in a buffer of its own was loaded with `WebCommand::Open`, which WebKit sends as no
  site's: `Sec-Fetch-Site: none`, the target's `SameSite=Strict` cookies, no `Referer`;
  one click on a hostile link forged a request), R86 (`tabs.update`), R91 (drawn pages'
  links to the owner's network), R94 and R95 (D81's rest) and D86 (the patch depth bound).
- **Decision (as built):**
  - **The page opens the owner's link as its window** (R100): the core evaluates
    `__edom.openLink(doc, url)` in edom's world, which calls that world's
    `window.open(url, '_blank', 'noopener')` (a page cannot replace it there). WebKit
    runs an evaluation as a user gesture, so its popup blocker lets it through, and
    sends the navigation with the page as its initiator, as Safari sends a
    Command-click's tab. The window WebKit asks for (`createWebView`) is taken as the
    owner's (`OwnerOpen`, matched by URL within 5 s): left behind unless Command-Shift,
    counted by R33 rather than R93. The owner's `http:` link is opened as `https:` first;
    if that fails the owner is told to open it again, which goes over `http:` as the
    page's, never as edom's load. The same holds for the yes to R21's question for a
    window and R66's for a link. Verified with a local server in an invisible window
    (`shell/tests/web.rs::a_link_opened_in_a_buffer_of_its_own_is_the_pages_navigation`):
    a Command-click's and an `F`'s link from `127.0.0.1` to `localhost` arrive
    `Sec-Fetch-Site: cross-site` with the `Lax` cookie only and
    `Referer: http://127.0.0.1:<port>/`; before, both arrived `none`, with the `Strict`
    cookie and no referrer, as the owner's typed load still does.
  - **An extension's `tabs.update`** is checked as its `tabs.create` (R86):
    `ExtTab::load_url` reports `TabAction::Load` instead of loading, and the core checks
    it with the one function both use (`web_extension_tab_may_load`) and loads it as
    edom's.
  - **A drawn page's link to the owner's network** (R91) is asked about each time with
    R21's question; the reader's links take the same path.
  - **Privacy and records** (R94, R95, R90): a PDF fetch's privacy is noted when it
    starts; a panic record hides a backquoted string to the line's last backquote; the
    remaining messages that named an address raw use `shown_url`.
  - **Patch depth** (D86): the mirror thread's shadow keeps each element's depth; a patch
    past 512 does not fit and the page sends a snapshot.
- **Alternatives:** the public ways to load a request were read for one that sends a
  load as the page's, and none says it does: `NSURLRequest.mainDocumentURL` is the
  cookie policy's first party, and nothing documents WebKit taking it as a navigation's
  initiator for `SameSite` or `Sec-Fetch-Site` (not measured: the page's own window was
  measured first and gives what Safari gives); `HTTPShouldHandleCookies = NO` would send
  no cookies, `Lax` included, and break every signed-in link; `attribution`
  (`NSURLRequestAttributionUser`) is about privacy reports; `loadSimulatedRequest` loads
  a response edom gives. WebKit's private
  `_WKNavigationAction` initiators are not allowed. A synthetic link click in edom's world
  would do as `window.open` does, with more of the page involved (its `click` listeners on
  an element of edom's). A question before every Command-click was rejected: Safari asks
  none.
- **What the owner notices:** a Command-clicked or `F` link's buffer is named `about:blank
  of <host>` until its page arrives (R96), and sites that need their `Strict` cookies for
  such a link (a few banks' and admin consoles' deep links) ask him to sign in again,
  as in Safari; an `http:` link whose site has no `https:` says to open it again;
  Command-click on a WebKit-shown PDF's or image's link says it cannot open it in a
  buffer of its own; the network question appears for a drawn page's (reader's) link to
  his router or NAS; an extension's tab load to a local host it was not granted is
  refused and said.
- **Not done:** D82 (harmless); D91 to D95 (spec/web/browser-security.md, fourteenth
  round) record what the fixes leave.
- **Tested** through the boundaries, each seen failing on main first (spec/web/browser-
  security.md §9, fourteenth round): windowed and invisible for R100 and R86, the engine
  for R91, the core for the rest, the shell's unit for R95.
