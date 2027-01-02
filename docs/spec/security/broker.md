# The capability broker

## 1. Scope

The one place every access edom makes outside itself goes through (`core/src/broker.rs`,
decision 0147): files, the network and Unix sockets, programs, and secrets; and, for the
Lisp runtime, the in-process guard that holds guarded Racket and Elisp code
(`lisp/runtime/package.rkt`), the way the runtime itself is started (`lisp-host/src/child.rs`),
and the Seatbelt sandbox spike (`lisp-host/src/sandbox.rs`, `lisp-host/sandbox/runtime.sb`).

Not here: who a request is for ([principals](principals.md)); what grants and trusted
directories are and how they are asked and kept ([grants-trust](grants-trust.md)); the
lifecycle of a running program, its pipes and ptys ([processes](../platform/processes.md));
the terminal daemon ([terminals](../platform/terminals.md)); WebKit's own network
(`webview/src/guard.rs` and the web specification).

## 2. Terms

- **Choke point**: one of `FileAccess`, `NetAccess`, `ProcessAccess`. A copy is a handle on
  the same shared state (trust, grants, the code hold); work on another thread takes a copy.
- **On-behalf principal**: the guarded principal (a package name or `remote-control`)
  whose command runs now, carried by a `ProcessAccess` and kept by copies taken while it
  was set.
- **Code hold**: a flag shared by every copy of `ProcessAccess`, set from a
  remote-control `open` until the owner's next command (SEC-0104).
- **Project environment**: what a `ProjectEnv` provider (the envrc package) sets and unsets
  for a directory.
- **Guard**: the Racket security guard `make-guard` builds for a guarded package.
- **Real path** (Racket side): a path made complete and simplified, with every link
  followed as far as it exists (`real`), computed with the parent guard's rights.
- **Readable roots**: the Racket installation (three levels above `collects`), the
  directory above `collects`, the config and add-on directories, the compiled-file roots and
  the library collection paths, each as a real path.
- **Local host** (`core::net::is_local_host`): a domain name of one label, or ending in
  `.localhost`, `.local`, `.home.arpa`, `.internal` or `.ts.net` (after removing a final
  `.`, ASCII case ignored), or `localhost` (one label); an IPv4 address that is loopback,
  private (10/8, 172.16/12, 192.168/16), link-local (169.254/16), unspecified (0.0.0.0) or in
  100.64.0.0/10; an IPv6 address that is `::1`, `::`, in fc00::/7 or fe80::/10, or an
  IPv4-mapped address of a local IPv4 address.

## 3. Interface

Rust (`edom_core`):

- `Broker`: `files()`, `net()`, `processes()`, `trust()`, `grants()`, `secrets()`,
  `waker()`, `may_run(principal, program)`; crate-internal setters reached through
  `Editor::set_file_system`, `set_fetcher`, `set_process_runner`, `set_process_policy`,
  `set_project_envs`, `set_secrets`, `set_waker`, and `set_on_behalf`.
- `FileAccess`: `metadata`, `canonicalize`, `read(path, max_len)`, `list`, `create_dir_all`,
  `remove_file`, `rename`, `remove_tree`, `copy_tree`, `write_atomic`, `create_new`,
  `write_private`, `write_private_kept`, `keep_backups`, `move_aside_broken`, ...
- `NetAccess`: `fetch_as(request, principal)`, `exchange_as(exchange, principal)`,
  `rpc_connect(endpoint, framing, waker)` (`core/src/jsonrpc.rs`), `json_exchange(path,
  message, timeout)`; crate:
  `allows(url)`, `listen_socket(path)`, `connect_own_socket(path)`. `NetPrincipal`
  (`Owner`, `Subresource { page }`, `Core(what)`, `CoreHosts { what, hosts }`,
  `CoreOrigin { what, origin }`), `is_local_host`, `is_local_url`, `host_within`,
  `secure_or_loopback`, `MAX_REDIRECTS` = 8.
- `ProcessAccess`: `check(command, principal)`, `spawn_as`, `spawn_piped`, `installed`,
  `bare()`, `trust()`; crate: `spawn`, `spawn_pty`, `prepare_pty`, `set_on_behalf`,
  `set_code_held`. `ProcessCommand::runs_code_from(dir)`. `ProcessPolicy`,
  `ProcessRequest`, `PROJECT_ENV_WAIT` = 60 s.
- `Secrets` (`read(account)`, `write(account, secret)`), `MemSecrets`; the shell's
  `KeychainSecrets` (service `edom Secrets`).

Racket (`lisp/runtime/package.rkt`, every export `protect-out`): `load-package!`,
`guard-package!`, `grant-package!`, `call-as-package`, `principal-procedure`,
`confine-principal!`, `check-unconfined!`, `plain-value`, `load-store-package!`,
`install-store-guard!`, `current-blanket-access`, `current-access-refused-sink`.

Rust (`edom_lisp_host`): `HostConfig::sandbox: Option<sandbox::Sandbox>`;
`sandbox::{command, available, resolve_racket, racket_roots, SANDBOX_EXEC, Sandbox}`.

No commands, settings or hooks of its own.

## 4. Behaviour

### The broker

- **R1** An editor MUST own exactly one broker. Every file, network and process access the
  core and the native packages make MUST go through its choke points; replacing the file
  system MUST also replace the one `file:` URLs and trust's path resolution use.

### Files

- **R2** `FileAccess` MUST pass every access to the file system it holds. Its capability
  check (`FileAccess::check`) allows every access: the core holds file access by principal
  only where a native command runs for one ([principals](principals.md#R19)) and in the
  runtime's guard (R25).
- **R3** `write_private(path, bytes)` MUST resolve `path` (following a link at the target),
  create `.NAME.edom-PID-N.tmp` beside it exclusively with mode 0600 (another name on
  `AlreadyExists`, a bounded number of times), write the bytes, rename it over the target,
  and then try to flush the directory; a failed flush is not an error.

### Network

- **R4** `NetAccess::check(url, principal)` MUST decide:
  - `Owner`: any URL;
  - `Core(what)`: `http:` and `https:` only;
  - `CoreHosts { hosts }`: `http:` or `https:`, the host not local, and the host equal to
    or a name under one of `hosts` (`host_within`: ASCII case ignored, a final `.`
    ignored, `export.arxiv.org` under `arxiv.org`, not `evilarxiv.org`);
  - `CoreOrigin { origin }`: `secure_or_loopback(url)` (`https:` with a host, or `http:`
    to 127.0.0.1 exactly) and the URL's origin equal to `origin`'s;
  - `Subresource { page }`: when `page` is `http:` or `https:`, a `file:` URL is refused,
    and an `http:`/`https:` URL on a local host is refused unless `page` is on a local host
    itself; when `page` is not `http(s):` anything is allowed (narrowed by R47).
  A refusal is `NetErrorKind::Denied` naming the principal and the URL.
- **R5** `fetch_as` MUST check the URL, fetch it without following a redirect, and on a
  redirect (`NetErrorKind::Redirect`, its message the `Location`) join the location to the
  current URL, refuse (`Denied`) a target that is not `http:` or `https:`, and check the
  target for the same principal before fetching it; at most 8 redirects are followed, then
  `Failed` "URL redirected more than 8 times". A `Location` that does not join is `Failed`.
- **R6** `exchange_as` MUST check the URL once and make the exchange only for `http:` and
  `https:` (else `UnsupportedScheme`); it MUST NOT follow a redirect: a 3xx answer is
  returned as it came.
- **R7** A `file:` URL MUST be read through `FileAccess::read` with the request's
  `max_len`; its content type is taken from the extension (`html`, `htm`, `xhtml`:
  `text/html`; `css`: `text/css`; `txt`, `text`, `md`, `rs`, `rkt`, `el`, `toml`,
  `json`: `text/plain`; otherwise none). Any other scheme is `UnsupportedScheme`.
- **R8** The real fetcher MUST send `User-Agent: edom`, keep no cookies or cache between
  requests, use the request's timeout for connecting and for the whole request, and refuse
  a body longer than `max_len` bytes (`TooLarge`).
- **R9** `connect_own_socket(path)` MUST connect only when `path` (links followed) is a
  socket owned by the current uid, and then only if the peer's uid (`getpeereid`) is the
  current uid; otherwise an error naming why. `rpc_connect` (to a socket) and `json_exchange`
  MUST connect only this way.
- **R10** `listen_socket(path)` MUST refuse a path where something accepts a connection
  ("PATH is in use"), remove a stale file there, and bind so that the socket is 0600 from
  the moment it can be reached at `path`, whatever the umask: bound in a fresh directory of
  mode 0700 beside it, made 0600 there and renamed into place
  (`edom_terminal::bind_private_socket`, SEC-0097). The socket check (`check_socket`)
  allows every path.

### Programs

- **R11** `ProcessAccess::check(command, principal)` MUST apply, in order, stopping at the
  first refusal:
  1. if the command `runs_code_from(DIR)` and the code hold is set: `Denied`, "PROGRAM
     would run code from DIR for remote control's open: it waits for your next command in
     edom";
  2. if it `runs_code_from(DIR)` and `DIR` is not trusted: `Denied`, "DIR is not trusted:
     PROGRAM would run code from it (trust-directory)" ([grants-trust](grants-trust.md#R20));
  3. the principal's grant ([grants-trust](grants-trust.md#R1), [grants-trust](grants-trust.md#R4));
  4. if an on-behalf principal *B* is set and `principal` is not `Lisp { package: B, .. }`:
     `take((B, process, PROGRAM))`, else `NotGranted`, "PRINCIPAL may not run PROGRAM for
     B: the owner has not allowed B to run it (list-grants)";
  5. the host's policy, if one is installed, given the command, the principal and effect
     `external`; without one, allowed.
  `PROGRAM` is compared as the command names it (`ProcessCommand::program`), before any
  `PATH` lookup.
- **R12** `spawn_as` (the pickers' and packages' reading runs) MUST first apply the project
  environment of the command's directory (or the editor's current directory), waiting for
  it at most `PROJECT_ENV_WAIT` (60 s), or not at all for a command made
  `without_env_wait`, then check (R11), then start. `spawn_piped` and
  `prepare_pty`/`spawn_pty` MUST apply the environment computed before without waiting.
  The environment is checked as part of the command (R11 sees it). `bare()` gives a copy
  with no project environments, through which direnv itself runs.
- **R13** A project environment's changes MUST be applied under the command's own: a
  variable the command sets or unsets keeps the command's value.
- **R14** The child's environment MUST be the editor's, then the project environment's
  changes, then the command's `env` and `unset`. When the `PATH` the child would get (the
  command's last `PATH`, else the editor's; none if the command unsets it) holds a relative
  entry (`.`, `bin`, an empty one), the child MUST get that `PATH` with those entries left
  out, and the program MUST be looked up on it.
- **R15** A child without a pty MUST be the leader of a new session with no controlling
  terminal, MUST get `GIT_TERMINAL_PROMPT=0` unless the editor's environment or the
  command names that variable, and a reading run's standard input MUST be `/dev/null`.
  A child on a pty gets neither (its terminal is its controlling terminal).
- **R16** `terminal`'s programs MUST be checked as `Principal::Core("terminal")`, also when
  the daemon of terminal sessions starts them instead of edom (`prepare_pty`).
- **R17** These are started outside the choke point and MUST be fixed programs of edom's:
  the Racket runtime (`lisp-host`), `edom-ptyd` (from beside the executable), the
  blocker's rule compiler (the shell binary), and the windowed tests' screen capture.
- **R18** The package store's git MUST run with `-c core.hooksPath=/dev/null -c
  protocol.ext.allow=never`, `GIT_TERMINAL_PROMPT=0`, empty `GIT_ASKPASS` and
  `SSH_ASKPASS`, `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`, every other
  `GIT_*` of edom's environment unset, and `GIT_DIR`, `GIT_WORK_TREE`, `XDG_CONFIG_HOME`
  unset; for a source a manifest named (untrusted), also `-c protocol.ssh.allow=never -c
  protocol.git.allow=never` and `GIT_SSH_COMMAND=false`.

### Secrets

- **R19** The broker's secrets MUST be a `MemSecrets` (in memory, lost at quit) until the
  front end gives another. The app MUST give `KeychainSecrets` (a generic password per
  account under service `edom Secrets`) only in the owner's plain run: not measured,
  scripted or timed, not with web inspection, not with web-extension apps, not with
  `--dev-lisp`.
- **R20** `Secrets::read` and `write` MUST NOT be called on the editor's thread (the
  Keychain may wait for the owner). No protocol request reaches the secrets: only native
  code does (today the bookmark sync).

### The Racket runtime

- **R21** The host MUST start the runtime with every variable whose name starts with `PLT`
  removed and with `-U -S <root>/lisp` (no user-specific collections, edom's given
  absolutely after the installation's), and `EDOM_ROOT` set to the canonical root. The
  unsandboxed runtime otherwise inherits the editor's environment.
- **R22** The unsandboxed runtime MUST connect to `lisp.sock` in a new directory created
  exclusively with mode 0700 under the system temporary directory (or `/tmp` when the path
  would exceed 103 bytes), named `edom-PID-N-NANOS`; the socket and directory MUST be
  removed once the connection is accepted or start-up fails.

### The guard of guarded Racket code

- **R23** A file given with `--package` that is not a directory or `.el` file MUST be
  loaded as a guarded package named by `source-file-string`, its directory its own; its own
  modules MUST be declared under a weaker code inspector made for it, and other modules
  under the runtime's. A directory or `.el` file MUST be loaded by elisp-lite's package
  loader under the same kind of guard.
- **R24** The guard's file check MUST, for a path *p*, compute its real path *r* and:
  refuse any access with mode `execute`; allow any access when *r* is at or below the
  package's own real directory, below a directory granted to it, or the code holds a
  `file` blanket; allow a read (no `write`, no `delete`) when *r* is at or below a readable
  root; else refuse. A refusal MUST call the access-refused sink with (package, `file`, the
  unresolved parent directory of *p*) and raise `exn:fail` "WHO: package P may not use
  TARGET (the owner was asked)".
- **R25** The guard's network check MUST allow only when the code holds a `net` blanket or
  the host, lowercased, is one granted to the package; else refuse with target the host
  (or "a port to listen on" when there is none). Every link creation MUST be refused.
- **R26** `call-as-package(name, thunk)` MUST, for a guarded `name`, run `thunk` on a new
  thread created with `current-package` = `name`, the package's guard and inspector, the
  given custodian (or the current one), a fresh plumber, and an environment holding only
  `HOME`, `USER`, `LOGNAME`, `PATH`, `TZ`, `TZDIR`, `LANG`, `LC_ALL`, `LC_CTYPE`,
  `LC_MESSAGES`, `LC_COLLATE`, `LC_NUMERIC`, `LC_TIME`, `TERM`, `TMPDIR`, `SHELL` (those
  present); inside that parameterization a prompt of its own for the default prompt tag
  whose handler calls an abort's thunk there. It MUST call on directly when the code
  already runs as `name` under its guard and no custodian is given; for a name that is not
  guarded it only parameterizes `current-package`.
- **R27** What the code raises MUST be converted on that thread: an exception rebuilt from
  its message (copied immutable), its marks and the fields the runtime distinguishes
  (`exn:fail:edom`'s kind, read and syntax errors' places, the contract, filesystem,
  network, user, unsupported and out-of-memory kinds); any other value becomes `exn:fail`
  "raised V", V printed there with `~e`, at most 1000 characters; a front end's converters
  first. The caller MUST re-raise the converted value; a break that ended the thread MUST
  be raised again as a break of the same kind; a break of the caller MUST be passed to the
  thread. A thread that ended with no result MUST raise "NAME: the package's code ended
  without returning: ...". Values returned MUST be returned as they are, after the result
  checkers ran on the thread.
- **R28** `plain-value(v)` MUST return `v` when it holds only immutable plain data (atoms,
  immutable strings and byte strings, paths, pairs, immutable vectors, boxes and hash
  tables of such, procedures made by `principal-procedure`, a front end's plain types), and
  otherwise a copy where each mutable container and string is copied and each other part
  (impersonators included) is replaced by its printed form; it walks at most 100000 parts,
  then gives `"..."`.
- **R29** Every export of the runtime's modules (`runtime/`, `elisp-lite/`, `init/`) MUST be
  protected except `runtime/error.rkt` and the part of `runtime/api.rkt` the control Lisp
  passes on as it is; `unix-socket-connect` and `unix-socket-listen` MUST ask the current
  guard for read and write of the socket's path first.
- **R30** A guarded package MUST NOT load a module whose path matches
  `/(racket/gui|mred|framework|mrlib|drracket|sgl|embedded-gui|gui-debugger)/`.
- **R31** A confined principal MUST have no directory of its own and MUST be refused
  (`check-unconfined!`) every registration: commands, keys, hooks, settings, modes,
  packages.
- **R32** A store package MUST load only when every regular file (not a link, not under
  `.git`) below its directory is listed with its SHA-256 and every listed file is present
  with that digest; each module read from its directory MUST be hashed as read, checked,
  and compiled from those same bytes, never from a `compiled/` directory.

### The sandbox spike

- **R33** `sandbox::command(racket, root, sandbox)` MUST run `/usr/bin/sandbox-exec -p
  PROFILE -D RACKET=... -D DATA=... -D TMP=... -D LIB_n=... -D READ_n=... RACKET -U -S
  ROOT/lisp`, with every path real (canonical) and UTF-8 (else an error), the data and
  temporary directories created if missing, `READ_0` = `ROOT/lisp` followed by the given
  read directories, and the environment cleared to `HOME`, `USER`, `LOGNAME`, `PATH`, `TZ`,
  `TZDIR`, `LANG`, `LC_ALL`, `LC_CTYPE`, `LC_MESSAGES`, `LC_COLLATE`, `LC_NUMERIC`,
  `LC_TIME`, `TERM`, `SHELL` (as present), `HOME` replaced when the sandbox names one,
  `TMPDIR` = the temporary directory with a trailing `/`, and `EDOM_ROOT`.
- **R34** The profile MUST deny by default and allow only: `process-exec` of `RACKET`;
  `dynamic-code-generation`; `sysctl-read` of the `hw.` and `machdep.` prefixes and the
  named `kern.*` and `vm.*` values in `runtime.sb`; `file-read-metadata` of any path;
  read and map-executable of `/System/Library`, `/System/Volumes/Preboot/Cryptexes/OS`,
  `/usr/lib` and each `LIB_n`; read of `/` (literal), `/private/var/db/timezone`,
  `/private/etc/localtime`, `/dev/urandom`, `/dev/random` and each `READ_n`; read and
  write-data of `/dev/null`; read and write of `DATA` and `TMP`; `signal` to itself; and
  `process-info*` for itself only, every other `process-info*` denied explicitly. It MUST
  allow no network operation, no Mach lookup and no fork. Generated rules MUST name only
  `-D` parameters, never a path.
- **R35** `racket_roots(racket)` MUST give racket's prefix (two levels above the
  executable) and, for each absolute library a thin 64-bit Mach-O image links
  (`LC_LOAD_DYLIB` and its weak, re-export, lazy and upward forms), transitively, at most
  64 images, skipping `/usr/lib` and `/System`: its `/nix/store/NAME` directory, else the
  directory above its `lib/`, else its directory. A file that is not such an image links
  nothing.
- **R36** A sandboxed runtime MUST be connected by a socket pair whose other end is its
  standard input (`--socket-fd 0`), with no socket path.
- **R37** Withdrawn (2026-11-22, SEC-0150): the app starts the sandbox of guarded
  packages whenever its run has a package store (R62). `HostConfig::sandbox` is still
  `None` unless set.

### What a guarded principal's programs get

- **R38** (SEC-0110) `Editor::start_process` for `Principal::Lisp { package }` whose
  package is not the owner's (`is_owner_package` false: fetched, guarded, remote control's
  `eval`) MUST refuse, with `Denied` ("P may not set NAME for PROGRAM: a package's programs
  run in your environment, and may change only LANG, LC_*, TERM, TZ, COLUMNS, LINES and
  NO_COLOR"), before the choke point and without asking, a command whose `env` or `unset`
  names a variable other than `LANG`, `LC_ALL`, `LC_` followed by upper-case letters or
  `_`, `TERM`, `TZ`, `COLUMNS`, `LINES` and `NO_COLOR` (`process::guarded_may_set`). Its
  program therefore runs in the owner's environment and is looked up on the owner's `PATH`
  (with a trusted project's changes, R13, R14). The owner's packages and native code are
  not held to this.
- **R39** (SEC-0113) For the same principals, `start_process` MUST refuse, with `Denied`
  and without asking, a program whose file name is `edom-ptyd` or `edom-ctl`, whatever its
  grants: `edom-ptyd`'s relays carry the daemon's token, and the daemon runs any program.
### Hardening: what the guard compares, and when

- **R40** The readable roots (R24) MUST NOT hold the user's home directory, `/`, `/Users`,
  `/private`, `/tmp`, or an ancestor of any of them, nor a directory a user other than
  root and the owner may write; a root that would is left out. The add-on directory
  (`find-system-path 'addon-dir`) MUST NOT be a readable root, since the runtime starts with
  `-U` and loads nothing from it.
- **R41** `real(p)` MUST resolve a symbolic link whose target does not exist to that target
  (read with `resolve-path`, made complete against the link's directory, then resolved as
  far as it exists), never to the link's own path; a link loop, or more than 32 links on one
  path, MUST make the access refused. The guard MUST compare the result, so a write through
  a dangling link in the package's directory to `~/Library/LaunchAgents/x.plist` is refused
  as a write there.
- **R42** The check of R24 and the system call after it resolve the path twice. So that
  nothing the package can change lies between them, a guarded package MUST NOT be loaded
  when its directory holds, at any depth and outside `.git`, a symbolic link whose target
  (R41) is outside the directory: `load-package!` and the store loader refuse it ("P holds a
  link out of its directory: REL"). With that, and link creation refused (R25), a package
  cannot make a path under its own directory resolve elsewhere by renaming its own files.
  A granted directory's own links (the owner's) are a residual: a package that may write
  there can race a rename against the check; the sandbox (R33 to R37) is the answer.
- **R43** A guarded package's code MUST run under a custodian of its own (one per package,
  made at load) whose memory is limited to 512 MiB; past it the custodian is shut down, its
  threads, ports and listeners end, the package's commands answer `package-stopped`, and the
  owner is told "P used more than 512 MiB and was stopped". Remote control's `eval` keeps
  its own limit ([remote-control](../platform/remote-control.md)). A package MUST NOT be
  able to hold the runtime's memory, or its threads, beyond its custodian.

### Hardening: the core's choke points

- **R44** `connect_own_socket` MUST decide on the connected peer, not only on the file: the
  file check (a socket of this uid) and the connect may see different files, so the peer's
  uid (`getpeereid`) after the connect is what holds; a peer of another uid MUST be
  disconnected before a byte is written.
- **R45** The host MUST accept the Lisp runtime's connection (R22) only from a peer of the
  user's uid, and only one: the listening socket is removed once one is accepted. A second
  connection, or one whose peer is not the user's, MUST be refused and the start fail.
- **R46** `is_local_host` (Terms) MUST also hold for: IPv4 0.0.0.0/8, 255.255.255.255,
  224.0.0.0/4, 198.18.0.0/15; IPv6 multicast (ff00::/8), IPv4-compatible addresses
  (`::a.b.c.d`) and NAT64 addresses (`64:ff9b::/96`) of a local IPv4 address; and domain
  names ending in `.lan`, `.home`, `.corp` and `.intranet`. A refusal MUST be decided on the
  parsed host (the `url` crate's: `http://2130706433/` is 127.0.0.1), never on the text.
  DNS rebinding (a public name resolving to a local address) stays uncovered in the core's
  fetcher; WebKit's views are held by their own rule list.
- **R47** A page that is not `http:` or `https:` (a `file:` page, `about:`) MUST be allowed
  only subresources of its own scheme and `http:`/`https:` to a public host: a local HTML
  file (from a repository) MUST NOT reach a local host, nor a `file:` URL outside its own
  directory.
- **R48** The project environment (R12) is a provider's output: it MUST be applied only
  for a directory the owner trusted ([grants-trust](grants-trust.md#R29)), MUST hold at
  most 4096 variables and 1 MiB of names and values, and a variable with NUL in its name or
  value, or `=` in its name, MUST be dropped. Past the bounds the whole environment is
  refused and the child gets none (as for an untrusted directory), with the echo area
  naming the directory.
- **R51** A core feature's list (grants-trust R1) holding a file name allows that name
  anywhere on the `PATH` the child gets; R11's "as the command names it" applies to Lisp
  grants and to absolute paths in a list. A feature that must run one exact program MUST
  list its absolute path (as `caffeinate` does).

### Hardening, second pass (2026-11-21)

- **R52** *The runtime is the child edom started.* The Lisp runtime's connection carries
  the owner's rights (every owner package's requests, `run-command` while it loads), so it
  MUST be bound to the process edom spawned, not to whatever of the user's uid connects
  first: either the connection is a socket pair whose other end the child inherits (as R36
  does for the sandbox), or the host MUST check, before reading a byte, that the peer's pid
  (`LOCAL_PEERPID`) is the child's, or the child MUST present a per-start token given to it
  outside its argument list. R45's uid check alone does not hold this. Every other socket of
  edom already needs a token (remote-control R64, R66; terminals' `edom-ptyd`); this one is
  the exception today. Another local process of the user is outside the threat model
  ([principals](principals.md#R47)), so this is defence in depth, as the token files are.
- **R53** *The socket path is not a secret.* The path of the runtime's socket is in the
  child's arguments (`--socket PATH`), which every process can list; R52's binding MUST
  NOT depend on the path being unknown.

### Hardening, third pass (2026-11-22): seams the packages' second pass found

- **R54** *A tree is removed and copied without following a link swapped in.* `remove_tree`
  MUST NOT delete what a link put at one of its paths during the removal points to: each
  entry is judged and removed through the directory it is in (an `openat`/`unlinkat`
  walk, or a check of the entry's own `lstat` against what was listed), never by the
  path's text again after the check. `copy_tree` and `copy_below` MUST copy a link as a
  link (its target text), at the top as below it, never the file or directory it names.
  (D17.)
- **R55** *A file is written without following a link when the caller says so.* Besides
  `write_atomic_mode`, which follows links as the owner's named files need, the file
  system MUST offer a variant that refuses a link at the name, as `write_private_here`
  does for edom's own files; every write of a name that a program or another principal
  can plant (a repository's files, a package's directory) MUST use it. (D18.)
- **R56** *A network read is bounded.* Every line or header read from the network
  (`read_line`, `read_until`) MUST be bounded in bytes before it is allocated: 64 KiB for a
  status or header line, and the body by its declared length or the caller's limit; a
  longer line is an error, not a larger buffer. (D19.)
- **R57** *A listing does not look through links.* `FileAccess::link_metadata` answers for
  a path itself (`lstat`), and `RealFs::read_dir` MUST NOT follow a link to tell whether it
  leads to a directory: a link into an automounted path (`/net/HOST`) would block the
  caller and tell HOST. Listings (dired, marginalia's file annotations) read links this
  way and look further only when the owner opens one.

### Hardening: the sandbox's lifecycle (built 2026-11-22, SEC-0150)

- **R49** When the app starts sandboxed runtimes, a sandboxed runtime that fails to start
  (the profile, `sandbox-exec` missing, a timeout) MUST NOT be replaced by an unsandboxed
  one for the principals it was for: the guarded packages assigned to it do not run, and
  the owner is told why. The host MUST NOT pass a sandboxed runtime a socket path, a file
  descriptor other than its socket pair, standard output and standard error, or an
  environment variable outside R33's list.
- **R50** A connection MUST be allowed to name only the principals assigned to it: the
  owner's runtime the owner packages, a package sandbox only its guarded packages (never an
  owner package or `remote-control`), the remote-eval runtime only `remote-control`. A
  request naming another MUST be refused (`effect-denied`) and logged; R5 of
  [principals](principals.md#R5) then holds per connection. Built for every connection in
  step 1 (SEC-0169): the owner's runtime's by [principals](principals.md#R69) (a name of a
  guarded principal refused), the sandbox's as before (a name it does not hold is
  `(unknown)`), the remote-eval runtime's by [principals](principals.md#R71) (every request
  `remote-control`'s, whatever it names).

### Hardening, third pass (2026-11-22): modules, spellings, descriptors

- **R58** *Only the installation's modules are declared with the runtime's inspector.* A
  module that guarded code loads (`require`, `dynamic-require`, `load`) MUST be declared
  under the runtime's code inspector (R23's "other modules") only when its file is an
  installation module: its real path (R41) under a readable root (R24, R40) and under no
  guarded package's directory (`installation-module?`). Every other module, a file in a
  directory granted to the package (read or write) above all, MUST be declared under the
  package's own inspector, or refused; and compiled code (`compiled/*.zo`) beside such a
  file MUST NOT be loaded. Otherwise a file grant is a guard escape: a package granted
  `~/notes` writes `~/notes/x.rkt` that requires `ffi/unsafe` or a protected export of
  `runtime/` (R29), requires it, and the module, declared with the runtime's inspector,
  calls C (`system`) or sends requests as any package, past the guard. (D22.)
- **R59** *One file, one name, on macOS's volumes.* APFS and HFS+ volumes are by default
  case-insensitive and normalization-insensitive (`Proj` and `proj`, NFC and NFD `é`, name
  one file), and `/System/Volumes/Data/Users/...` names what `/Users/...` names. Every
  decision this part makes by comparing paths (the guard's R24, the loader's "own
  directory" test of R23 and R58, `package-of-path`, trust's `allows`, a `file` grant's
  cover) MUST compare names as resolved to one spelling per file: existing components as
  the file system stores them (`realpath(3)` on macOS gives the stored case and form),
  links and firmlinks followed. A spelling that the comparison does not recognise MUST only
  ever refuse, never allow and never take a file out of the package's own directory's
  rules; and a question asked because of a spelling MUST name the resolved form, so that
  granting it once ends the questions. (D23.)
- **R60** *Names refused outright are refused in every spelling.* R39's names (`edom-ptyd`,
  `edom-ctl`) MUST be compared after ASCII case folding and Unicode normalization of the
  program's file name, and, for a program given by path, after resolving it (R59), so that
  `EDOM-PTYD` or `/Applications/edom.app/Contents/MacOS/Edom-Ptyd`, which run the same file
  on a case-insensitive volume, are refused as `edom-ptyd` is. A copy under another name is
  outside what a name check can see (R69 of [processes](../platform/processes.md#R69)).
  (D24.)
- **R61** *A listener does not spin when the process is out of descriptors.* Every accept
  loop of edom's sockets (remote control's, the edit server's, `edom-ptyd`'s, the
  askpass socket of [remote-files](../platform/remote-files.md#R16)) MUST, on an `accept`
  error other than `EINTR` and `EWOULDBLOCK` (`EMFILE`, `ENFILE`, `ENOBUFS`,
  `ECONNABORTED`), wait at least 100 ms before the next `accept`, so that a process out of
  descriptors does not hold a core at 100 % until one is freed. (Remote-control D13 for
  two of them; D25 here for the daemon.)

### The sandbox of guarded packages (2026-11-22, SEC-0150)

- **R62** *Two runtimes.* With `HostConfig::sandbox` set, a `Session` MUST run two Racket
  runtimes, each its own connection (`LispHost`): the owner's, unsandboxed, with the init
  files, edom's own Lisp and the libraries the owner approved by their content
  ([principals](principals.md#R72)); and one shared sandboxed runtime (R33 to R36, started
  with `--sandboxed --id-base 1099511627776`, no init file), which holds every `--package`
  file and every package `use-package` loads whose content the owner did not approve to
  run as him: from a directory the sandbox reads (the store), or from elsewhere
  (`#:load-path`, a directory of the owner's), whose files, as the owner trusted them, are
  copied into the sandbox's data directory first (SEC-0169). Remote control's `eval` runs
  in a third runtime, sandboxed alike ([principals](principals.md#R71)). The app
  MUST set the sandbox whenever its run has a package store: data `sandbox/` beside the
  store, reading the store. Without `HostConfig::sandbox` there is one runtime, as before.
  The sandbox MUST start only when there is something to run in it: at the session's
  start only for `--package` files; otherwise not until the first package it is to hold
  loads (declared with use-package, enabled with `package-enable`, after `reload-init`),
  so that an owner whose configuration uses only native packages runs no second runtime.
  Without `HostConfig::sandbox` no guarded package runs at all
  ([principals](principals.md#R70)).
  A sandbox started for a load MUST connect off the editor's thread (it has nothing to
  load before `ready`) and the loads wait for it; one started for `--package` files is
  spawned beside the owner's runtime and waited for only at the first key or pump, so
  never before the first frame (`Session::settle_sandbox` waits at once, as
  `Session::with_lisp` does). Neither start is said unless it fails (R49).
  Since step 2 (SEC-0170) the shared runtime holds only the packages without powers; each
  package with powers runs in a sandboxed runtime of its own, under the same profile with
  a data directory of its own, started the same ways, at most `sandbox-max-runtimes` at
  once ([principals](principals.md#R73), R74), and `--package` files are placed, and their
  runtimes spawned, once the owner's runtime is ready (which of them holds powers is the
  editor's to say), not beside it.
- **R63** *Routing.* An invoke (a key, `M-x`, a hook's command, a lazy call) MUST go to the
  runtime that defined the command (`define-command` on that connection; a mode's body, the
  runtime holding the mode's package); a `run-command` of one runtime naming a Lisp command
  of the other MUST be run there as an invoke for the same principal, joining the same undo
  step, and its request answered in the first when it is done (a forward); advice of one
  runtime on the other's command MUST NOT be sent with the invoke (it does not run). A
  hook's run, a timer's run and a prompt's answer MUST go to the runtime whose id they name
  (R64); process output and ends to the runtime that started the process; a grant to the
  runtime holding the package; setting changes to both; transactions (after-change) to
  each runtime that subscribed. While either connection's writer is full, process output
  stays with the editor (whose readers are then held, for both). A package the sandbox
  loaded MUST be said loaded (its lazy calls and keys run) only after the owner's runtime
  ran the init files' `#:config` for it (`run-config`, protocol 20), as with one runtime.
- **R64** *Ids are each runtime's.* The sandboxed runtime MUST number its requests, hook
  handlers (timers included) and advice from `--id-base` + 1 (2^40 + 1), and its host its
  invokes from 2^40; the owner's stay below. The host of the sandbox MUST refuse
  (`effect-denied` "the sandboxed runtime may not name ...: it is another runtime's", and
  log it) a `subscribe`, `unsubscribe`, `advise`, `unadvise` or `read-from-minibuffer`
  whose id is below 2^40, so that it can neither remove, replace nor answer for the owner's.
- **R65** *The sandbox's end.* When the sandboxed runtime's connection ends (a crash, a
  kill, a protocol error, its memory), its host MUST fail its invokes with `lisp-dead`,
  answer the forwards it was running with `lisp-dead` in the other runtime, report each
  package it was loading as failed, withdraw only its own prompt (ids from 2^40), and the
  session MUST say once "The sandbox of guarded packages stopped (WHY); their commands do
  not run until restart-lisp. Your own Lisp goes on." The owner's runtime MUST go on: its
  connection, commands, hooks and prompts are untouched. The sandbox MUST NOT be started
  again by itself (a crash may be an attack, and a loop would cost each time): `restart-lisp`
  and `reload-init` start both runtimes afresh. Loads routed to a stopped sandbox fail with
  "guarded packages run only in the sandbox: WHY".
- **R66** *What the sandbox reaches, it reaches through the core.* Inside the sandbox the
  OS refuses (EPERM) every file outside its installation, `<root>/lisp`, the store and its
  data and temporary directories, every network operation and every program. A guarded
  package's access to a directory the owner granted it MUST then be made by the core: on
  the OS's refusal, elisp-lite's `insert-file-contents`, `write-region` (and
  `append-to-file`), `directory-files` and `delete-file` send `file` (protocol 20) with
  `op` `read`, `write`, `append`, `list` or `delete`; the core MUST serve it only for a
  guarded principal (the owner's code makes its own), only when the path with its links
  followed is at or below a directory granted to that principal, through `FileAccess`,
  with at most 8 MiB a read or write and 100,000 names a listing; otherwise it MUST refuse
  with `not-granted` "P may not use DIR (the owner was asked)" and ask the owner about the
  directory as R24's sink does. Programs go through `process-start` as before (R11, R38).
  The network has no brokered path: a guarded package has none in the sandbox, whatever
  its `net` grants (D26).
- **R67** *The escape suite.* Each way out of the in-process guard known (a place, a
  future, `ffi/unsafe`'s `open` and `system`, a module declared under a library's name, a
  struct's printer, an abort to the default prompt, a plumber's flush callback, a Unix
  socket made through the FFI, a module written to a writable directory and loaded (D22's
  way), TCP, `subprocess`, `fork`, Mach lookups, signals and process information of the
  parent) MUST, run with the guard switched off under the profile the host uses, fail at
  the OS (EPERM, or no program run), and succeed without the profile, so that the profile
  is what stops it. The in-process guard stays as the second layer inside the sandbox:
  between the packages that share it, it is the only one (D27).

### Fourth pass: the two runtimes together (2026-11-22)

- **R68** *A brokered file request does not hold the editor thread.* R66's `file` requests
  MUST be served off the editor's thread (a worker, its reply sent when it is done), or
  each MUST be held to the pump slice (R27 of [runtime](../lisp/runtime.md#R27)) by
  stopping and failing a request that would take longer. A read or write of 8 MiB with
  its flushes, or any request on a network or iCloud volume, takes tens of milliseconds
  to seconds; a guarded package that writes a cache file from a timer would otherwise
  hold the owner's typing that long at every write, which invariant 5 forbids. (D28.)
- **R69** *A brokered append adds or fails.* `file` with `op` `append` MUST leave the
  file's old bytes in place followed by the new ones, or fail with the file untouched. When
  the old content cannot be read whole (it is larger than R66's 8 MiB, is not a regular
  file, cannot be read), the request MUST fail with that error; it MUST NOT write the new
  bytes alone over the file. A missing file is created with the new bytes. (D29.)
- **R70** *A brokered delete removes the name it is given.* `file` with `op` `delete` MUST
  remove the directory entry at the path given (its directory's links followed for the
  grant's check), as Emacs's `delete-file` removes a symbolic link and not the file it
  points to; it MUST NOT resolve a link at the last component and remove the target.
  (D30.)
- **R71** *The sandbox says loaded only what it was asked to load.* The sandbox's host
  MUST take a `package-loaded` only for a package it sent `load-package` for and has not
  yet heard from; any other MUST be refused as R64's names are (logged, and nothing done),
  so that the sandbox can neither have the owner's runtime run a package's `#:config`
  (R63's `run-config`) before the package has loaded, nor say a package of the owner's
  runtime loaded or failed. (D31.)
- **R72** *A runtime's end ends what it asked the other to run.* When either runtime's
  connection ends, a forward it made (R63) that the other runtime is still running MUST be
  cancelled there (`cancel`, as `keyboard-quit` does, R34 of
  [runtime](../lisp/runtime.md#R34)), so that no command goes on for a principal whose
  runtime is gone, editing buffers in its name with no one to answer to. (D32.)
- **R73** *The owner's runtime's end leaves the sandbox's prompts alone.* When the owner's
  runtime ends while the sandbox runs, its host MUST withdraw only the owner's prompt and
  answers (ids below 2^40), as R65 has the sandbox's end withdraw only its own. A sandbox
  prompt withdrawn for any reason MUST be answered `quit`, so that the command that asked
  ends instead of waiting until `restart-lisp`. (D33.)
- **R74** *A brokered read fits one reply.* A `file` read MUST either answer the whole file
  or fail with `too-large` naming R66's bound; the bound MUST be one that the reply, as
  sent (each byte above 127 two bytes of UTF-8, quotes and backslashes escaped), fits in
  one frame (16 MiB). (D34.)

### Fifth pass: the file worker (2026-11-22)

- **R75** *A brokered request is checked when it is made.* R66's grant check and the
  resolution of links it rests on MUST hold at the moment the file is touched, not only
  when the request arrived: a request queued behind others (R68's worker) MUST be
  resolved and checked again on the worker immediately before it is made, against the
  grants as they are then, or be made through descriptors opened component by component
  from the granted directory without following links (`openat` with `O_NOFOLLOW`), so that
  no earlier request in the queue can change what a checked path names. Otherwise a
  package granted `G` sends, in one burst, `rename G/s G/s.old`, `rename G/l G/s` (where
  `G/l` is a symbolic link already in `G` that points out of it, as dotfiles and Nix
  checkouts have) and `write G/s/F`: all three are checked before the first is made, and
  the write lands at the link's target with the owner's rights. A request whose runtime's
  connection has ended before it is made MUST NOT be made, and a grant the owner revoked
  MUST stop every request not yet made. (D35.)
- **R76** *Resolving a brokered path is file work too.* R68's "off the editor's thread"
  covers resolving the path (`realpath`, which looks at every component and waits as long
  as a read on a volume that stopped answering), not only the read or write: no
  `canonicalize` or `metadata` of a requested path MUST run on the editor's thread. (D36.)

- **R77** *Every program on a host passes the choke point.* Every program started on a host
  (piped, read-only, on a pty, or a session created in the host's terminal daemon to run a
  command line) MUST pass `ProcessAccess::check` with its on-behalf principal
  ([remote-files R176](../platform/remote-files.md#R176)). Tests MUST start a command with
  an untrusted remote `runs_code_from`, and one whose `runs_code_from` is on another
  identity than its `dir`, through the choke point alone and see each refused.

### Tenth pass (2026-11-24)

- **R78** *A guarded package's procedure that reaches the owner's code runs as the
  package.* Every way the runtime hands the owner's code a procedure a guarded package
  made MUST hand it wrapped by `principal-procedure` (or not at all): `hook-functions`'
  answer, the values `call-as-package` returns (R27's "returned as they are" holds for
  data, not for procedures), the advice and watchers listed to the owner, and a value of
  an Elisp or control-Lisp variable the package set. Calling such a procedure from the
  owner's code MUST run it as the package, under its guard (R26), as R28 already holds
  procedures printed or examined. Guard-only (principals R44).

### Step 2: brokered network (2026-11-26, SEC-0170)

- **R79** *The network, through the core.* A sandboxed runtime has no network of its own
  (R33); code reaches it with protocol 24's `net` request (control Lisp's `fetch-url`),
  which the core MUST serve only for an `http:` or `https:` URL with a host, fetched with
  `GET` through `NetAccess::fetch_as` as `NetPrincipal::Package`: allowed only when every
  principal of the request's chain other than the owner ([principals](principals.md#R62))
  holds a `net` grant naming the URL's host (or `host:port` for a port the scheme does not
  imply), or the network whole (remote control's `network`); a package that shares a
  runtime holds none ([principals](principals.md#R73)). Every redirect MUST be checked
  against the hosts all of them hold, as the first URL was. A refusal is `not-granted`
  ("P may not reach HOST (the owner was asked)") and asks the owner about that host for the
  first principal that lacks it. The fetch MUST be made off the editor's thread (a thread
  per request, at most 8 at once per runtime, then `net-error`), its body read up to 4 MiB
  and answered `(URL CONTENT-TYPE BODY)`, the body's bytes as a Latin-1 string; a reply
  past the frame limit is refused `too-large`. The owner's code may use it too, as the
  owner.

### Step 4: handles (2026-11-26, SEC-0172)

- **R80** *A granted directory is a handle.* A brokered file request (R66) MUST be made
  below the handle of the directory the covering `file` grant names: the directory opened
  once (its descriptor, `edom_terminal::dirfd::DirFd`, on the operating system's file
  system), at the grant's first use, its own path's links resolved then; every access
  below it walks the request's path name by name from that descriptor with `O_NOFOLLOW`,
  refusing `..` and any symbolic link on the way or at the name ("is a symbolic link,
  which is not followed below a granted directory"), so the path the grant was checked on
  is the path used whatever is swapped in after the check, and nothing outside the
  directory is reached through a name in it. A write goes through a temporary file beside
  the name and `renameat`, replacing a link at the name rather than writing through it; a
  delete unlinks the name; a rename or copy that must not replace uses `RENAME_EXCL`
  (`RENAME_NOREPLACE`) or `O_EXCL`. The covering grant is the one with the longest
  directory; a blanket `file` grant (remote control's `files`) is a handle on `/`. A file
  system without descriptors (the in-memory one of tests) holds the path and refuses a
  link at any name.
- **R81** *A handle is its grant's.* Handles MUST be kept by the grant, which names its
  principal, so another principal never reaches one; a package that shares a runtime and
  `(unknown)` hold none (principals R73, R63); a grant taken back (`revoke-grant`, a
  blanket changed, another edom's write of the grants file) MUST close its handle, and a
  request checked before and made after is refused.
- **R82** *In a sandboxed runtime the broker decides granted files.* A refusal of the
  runtime's in-process guard inside a brokered access (elisp-lite's file primitives,
  control Lisp's `insert-file-contents` and `directory-files`) MUST be handed to the core's
  broker, which holds the one copy of the grants (principals P10), decides and asks the
  owner; the guard there MUST NOT ask a question of its own about the file. The guard only
  refuses more, never allows more (principals D44, D43's files half).

- **R83** *Version control's metadata is not a granted file.* A guarded principal's
  write, rename, delete or copy below a granted directory MUST be refused for a name inside
  version control's metadata (`.git/`, `.jj/`, `.hg/`, a `.git` file) unless the grant
  names that directory itself ([grants-trust](grants-trust.md#R60)).
- **R84** *A net handle does not reach the owner's network.* A guarded principal's fetch
  (R79) MUST be refused when its host resolves, at that fetch or a redirect, to a
  loopback, private, link-local or unique-local address, unless its grant names that
  address or `localhost` itself; the address checked MUST be the one connected to.
- **R85** *A sandboxed runtime reads only its own.* A sandboxed runtime's profile MUST let
  it read only edom's Lisp, the store's entries assigned to it and the copies of its own
  `--package` and `#:load-path` files in its data directory: a `--package` file is copied
  as a `#:load-path` package is (principals R72), never read where it lies, and no
  runtime's read directories are copied into another's.
- **R86** *The guard holds no grant the core holds inert.* A grant MUST NOT be sent to, or
  installed in, the in-process guard of a runtime where the core does not honour it (a
  package that shares the sandbox, R73.2): the guard only refuses more (principals P10).
- **R87** *A request made under a handle stops with it.* A brokered file operation MUST
  hold its grant's handle by the grant, not by a copy of the descriptor taken at the check:
  a grant taken back between a request's check and its operation refuses the operation
  (R81 within a job, not only between jobs).
- **R88** *A granted directory is opened without following links.* The directory a handle
  opens MUST be opened name by name from `/` with `O_NOFOLLOW` (or once with
  `O_NOFOLLOW_ANY`) after its links are resolved, so a link swapped above it between the
  resolution and the open is not followed; a file opened to read through a handle whose
  link count is above one MUST be refused unless the grant says so.

### Step 14: runtimes in other languages (2026-11-30, decision 0193)

- **R89** *A program under its own profile.* A package's program runtime
  ([packages](../packages-system/packages.md#R122)) MUST be started as
  `/usr/bin/sandbox-exec -p PROFILE -D ... FILE --socket-fd 0 --id-base N ARG ...`, with
  `lisp-host/sandbox/program.sb`: deny by default; exec of FILE alone, and of the
  interpreter its `#!` line names when it has one; read and map FILE, the system's
  libraries, the directories of the libraries FILE and its interpreter link and the
  interpreter's installation (never `/`, never a directory that holds the owner's home);
  read the checked copy of the package's own files and nothing of the store, another
  package or the owner; an interpreter that is set-user-ID or set-group-ID, or that lies in
  the package's own directory (bytes nobody checked), MUST be refused; write only its own data and temporary directories; no network,
  Unix-domain sockets included, no fork, no Mach service, no code generated at run time, no
  other process's information. FILE is the copy R123 makes, in a directory the profile
  does not let it write. Its environment MUST be cleared to SEC-0092's list and its own
  `TMPDIR` (no `EDOM_ROOT`, nothing of edom's); its standard input is one end of a socket
  pair, its output and error go to the log, and it MUST inherit no other descriptor, not
  even one the editor itself inherited open from what started it. Each
  manifest argument is one `argv` entry after the core's: nothing is read by a shell.
- **R90** *Powers through the core.* Every power of a program package MUST be used through
  the core's choke points (`process-start`, `file`, `net`, keys, calls, hooks), decided
  for `Principal::Package(NAME)` and its chain as for a sandboxed Lisp package with powers
  ([principals](principals.md#R73)): its runtime is one of its own, every request on the
  connection is the package's whatever it names, and a request naming another package is
  refused (`effect-denied`). The profile opens nothing a power names.
- **R91** *A flood holds back only itself.* A program that sends requests faster than it
  reads their answers MUST be held back by its connection's bounded queues (the inbox, the
  outbox's high water, `spec/lisp/runtime.md#R104`'s limit), never by the editor's thread
  waiting: the session's pump serves a slice and returns.
- **R92** *Its start and its end.* A program that has not said `hello` and `ready` within
  10 s (or the session's startup timeout, if shorter), or that sends what is not a message,
  MUST be killed and its package not loaded, the owner told "NAME does not run: its
  sandboxed runtime did not start: WHY; edom never runs it outside one". One that ends is
  its runtime's end (R65): said once, its commands fail until `restart-lisp`, it is not
  started again by itself, and no other runtime is touched.

- **R93** *A program sees the names and attributes of its own paths only.* `program.sb`
  MUST NOT allow `file-read-metadata` of every path: only of what it may read or write, of
  each directory above those paths (`ANC_<n>`, one `-D` parameter each, generated; `/` is
  read already), and of `/dev/fd` (its own descriptors). A stat of any other path, one
  under the owner's home directory among them, MUST be refused by the operating system
  (EPERM). A name that does not exist still answers ENOENT (the lookup fails before the
  rule is asked), so whether a path exists can be told; its type, size and times cannot.
  The Racket runtime's `runtime.sb` keeps `file-read-metadata` of every path (D6): elisp-lite's
  file predicates stat the paths the core grants through the broker, which answers no
  metadata (decision 0198).

## 5. State and persistence

The broker keeps the choke points, the secrets store, the waker, and the editor's side of
trust and grants (files and questions, [grants-trust](grants-trust.md)). The code hold and
the on-behalf principal are in memory. The broker writes no file of its own. The Racket
guard keeps, in the runtime's memory, each guarded package's directory, granted
directories (real paths) and hosts (lowercased), and the store's file digests.

## 6. Errors

| Where | Kind | Message (shape) |
|---|---|---|
| net | `Denied` | "the core (W) fetches only http: and https:, not URL"; "... may not reach URL on this machine or the local network"; "the core (W) has no grant for HOST"; "the core (W) speaks only https:, not URL"; "the core (W) may reach only ORIGIN, not URL"; "PAGE is a web page and may not read the file URL"; "PAGE is a public page and may not reach URL on this machine or the local network"; "URL redirected to NEXT, which is not a web address" |
| net | `Failed` | "URL redirected more than 8 times"; "URL redirected to \"L\", which is no URL"; "Cannot fetch URL: E"; "Cannot connect to PATH: it is not a socket / the socket belongs to user U, not to you / the process behind it runs as user U, not as you" |
| net | `Status(n)` | "URL answered with status N"; "URL redirected without saying where" |
| net | `TooLarge` | "URL is larger than the limit of N bytes" |
| process | `Denied` | R11.1, R11.2, a core refusal, R38, R39 |
| process | `NotGranted` | R11.4, a Lisp refusal |
| process | `NotFound` / `Denied` / `Failed` | "Cannot run PROGRAM: E" (the system's error) |
| Racket guard | `exn:fail` | "WHO: package P may not use/reach TARGET (the owner was asked)" |
| Racket guard | `exn:fail` | "load: package P may not load PATH: the GUI libraries reach the clipboard and the screen without asking its guard" |
| Racket guard | `exn:fail` | "P may not WHAT: it may query, edit and run commands, not leave code behind (decision 0070)" |
| store | `exn:fail` | "load-package: REL is not a file of the package the owner trusted ..."; "... changed after the owner trusted it ..." |

## 7. Security

The broker is where invariant 4 is enforced for edom's own process. What holds and what
does not:

- Programs: every start the core makes is checked (R11); the on-behalf rule makes a
  guarded principal's grant necessary whichever feature starts the program. A guarded
  package's program runs in the owner's environment (R38), and never as `edom-ptyd` or
  `edom-ctl` (R39). Core features
  are held to program *names* (R1 of grants-trust): `rg` on the pickers' list allows any
  program whose file name is `rg`, wherever it is, because a project's `PATH` (direnv) or a
  command's own decides the lookup. Relative `PATH` entries are removed (R14).
- Network: a page cannot reach local hosts through edom's renderer, on any redirect hop
  (R4, R5). DNS rebinding (a public name resolving to a local address) is not covered.
- Files: the core's file choke point checks nothing by principal (R2); a guarded package's
  native commands are held in [principals](principals.md#R19), its Racket code by the guard.
- Bounds: the guard compares resolved paths (R41) of a directory with no link out (R42);
  a package's memory is its custodian's (R43); a provider's environment is bounded (R48);
  every socket is decided on its peer (R44, R45).
- The guard (R23 to R32) is in-process and best-effort: a bug in Racket's security guard
  or inspector, or a place where owner code handles a package's value outside
  `call-as-package`, is the owner's rights. The sandbox spike (R33 to R37) is the planned
  answer and is not used by the app.

## 8. Performance

- `fetch_as` and `exchange_as` block; they MUST NOT run on the editor's thread.
- `spawn_as` may wait up to 60 s for a project environment; it MUST NOT run on the
  editor's thread.
- `ProcessAccess::check` MUST NOT block (it may run on any thread): it takes the grants
  and trust mutexes and resolves one path.
- A guarded call costs a thread per `call-as-package` from another principal
  (SEC-0081). The sandbox spike's start cost was measured: 373 ms sandboxed against 345 ms
  (medians of 5), `docs/design/measurements.md` 2026-11-20 (`tests/integration/tests/sandbox.rs::sandbox_costs`, ignored by default).
- The sandbox of guarded packages (R62) costs nothing until a guarded package is to run in
  it; then a second runtime: about 110 to 140 MiB idle, started off the editor's thread or
  after the first frame; a guarded command's round trip and the latency gate
  are unchanged (`docs/design/measurements.md` 2026-11-22, `sandbox::sandbox_costs`,
  `sandbox::sandbox_per_package_costs`, the gate with `EDOM_BENCH_SANDBOX=1`).

## 9. Conformance

| Rule | Test |
|---|---|
| R54 | `core/src/fs.rs::tests::links_in_a_tree_are_copied_and_removed_as_links` (links removed and copied as links; the swap mid-delete is the standard library's; a link at the top is copied as what it points to, D21) |
| R55 | `core/src/fs.rs::tests::links_in_a_tree_are_copied_and_removed_as_links` (`write_atomic_here` replaces a link, never writes through it) |
| R56 | unchecked (an RPC line and `json_exchange`'s answer are bounded, `jsonrpc::MAX_MESSAGE`, `EXCHANGE_ANSWER_LIMIT`) |
| R57 | unchecked (`MemFs` has no links) |
| R1 | unchecked as a whole |
| R2 | unchecked (the check is a no-op) |
| R3 | unchecked here (the files specification's tests of `write_private`) |
| R4 | `core/src/net.rs::a_page_reaches_what_its_principal_may`, `::every_spelling_of_this_machine_is_local`, `::local_and_private_hosts_are_told_from_public_ones` |
| R5 | `core/src/net.rs::every_redirect_is_checked_as_the_first_url_was` |
| R6 | unchecked |
| R7 | `core/src/net.rs::http_goes_to_the_fetcher_and_files_to_the_file_system`, `::bodies_over_the_limit_are_refused` |
| R8 | `core/src/net.rs::bodies_over_the_limit_are_refused` (limit only, through the fake); the real fetcher unchecked |
| R9 | `core/src/net.rs::only_a_socket_of_the_owners_is_connected_to` |
| R10 | `core/src/net.rs::a_socket_listened_on_is_private_and_one_in_use_is_refused`, `terminal/src/lib.rs::tests::a_private_socket_is_bound_beside_and_renamed_into_place` |
| R11 | edom-lsp's a_core_feature_runs_only_its_own_programs, `core/tests/principals.rs::programs_need_a_process_grant_whichever_feature_starts_them`, the distribution's an_untrusted_repository_runs_nothing_until_it_is_trusted, `tests/integration/tests/remote_control.rs::an_opened_file_starts_nothing_until_the_owner_acts`; the order unchecked |
| R12 | unchecked here (envrc's tests) |
| R13 | unchecked |
| R14 | `core/src/process.rs::relative_path_entries_are_left_out` (the lookup on the cleaned `PATH` unchecked) |
| R15 | `core/src/process.rs::real_children_lead_their_own_session_and_git_does_not_prompt` |
| R16 | unchecked |
| R17 | unchecked |
| R18 | `core/src/package/store.rs::tests::the_stores_git_runs_apart_from_the_owners` |
| R19 | unchecked |
| R20 | unchecked |
| R21 | `lisp-host/src/child.rs::the_runtime_sees_only_edoms_and_the_installations_collections`, `lisp-host/tests/spawn.rs` |
| R22 | `lisp-host/src/child.rs::socket_dirs_are_fresh_private_and_removed` |
| R23 | `lisp/runtime/tests/package-test.rkt` "a package reads and writes its own directory", "an Elisp file given with --package loads through elisp-lite under the same guard" |
| R24 | `lisp/runtime/tests/package-test.rkt` "a package may not read the owner's files, and the core is told", "a package cannot run programs", "a link in a package's directory does not reach outside it", "what the owner grants holds from then on" |
| R25 | `lisp/runtime/tests/package-test.rkt` "a package has no network unless granted" |
| R26 | `lisp/runtime/tests/package-test.rkt` "an abort to the default prompt ends on the package's thread, under its guard", "a package's flush callback never runs as the owner", "breaks reach the package's thread, and come back as breaks"; `lisp/runtime/tests/elisp-guard-test.rkt` "guarded code sees the environment without its secrets" |
| R27 | `lisp/runtime/tests/package-test.rkt` "a value a package raises is printed under its guard, never as the owner (SEC-0081)", "a chaperoned exception's accessor runs under the package's guard" |
| R28 | `lisp/runtime/tests/package-test.rkt` "plain values cross as they are; others are printed" |
| R29 | `lisp/runtime/tests/package-test.rkt` "a package cannot reach the runtime's sockets, client or Elisp internals", "connecting to a Unix socket asks the guard" |
| R30 | unchecked (SEC-0092 says verified by hand) |
| R31 | `lisp/init/tests/remote-control-test.rkt` "it may not leave code behind" |
| R32 | `lisp/runtime/tests/store-package-test.rkt` "a changed file, a file not listed, or a missing one is refused", "a file changed after loading is refused when it is read later", "a compiled/ directory of the package is never used" |
| R33 | `tests/integration/tests/sandbox.rs::the_sandbox_lets_the_runtime_read_its_own_and_write_its_data` |
| R34 | `lisp-host/src/sandbox.rs::the_profile_names_parameters_and_no_paths`, `tests/integration/tests/sandbox.rs::the_sandbox_refuses_to_read_ssh_keys_under_home`, `::the_sandbox_refuses_to_read_outside_its_directories`, `::the_sandbox_refuses_to_write_outside_its_data`, `::the_sandbox_refuses_tcp_without_needing_the_network`, `::the_sandbox_refuses_unix_sockets_even_in_its_own_directory`, `::the_sandbox_refuses_to_run_programs_or_fork`, `::the_sandbox_refuses_mach_services_and_so_the_pasteboard`, `::the_sandbox_refuses_to_signal_or_inspect_its_parent`, `::a_place_a_guarded_package_starts_in_the_sandbox_is_held_by_the_os` |
| R35 | `lisp-host/src/sandbox.rs::library_roots_are_store_paths_or_the_directory_above_lib`, `::a_file_that_is_not_mach_o_links_nothing` |
| R36 | `tests/integration/tests/sandbox.rs::a_sandboxed_runtime_starts_and_runs_a_guarded_packages_command` |
| R37 | withdrawn |
| R38 | `core/tests/grants.rs::a_guarded_package_runs_its_programs_in_the_owners_environment` |
| R39 | `core/tests/grants.rs::a_guarded_package_never_runs_edoms_own_relays` |
| R40 | `lisp/runtime/tests/package-test.rkt` "the readable roots hold neither the home directory nor an ancestor, nor the add-on directory" (roots writable by others unchecked) |
| R41 | `lisp/runtime/tests/package-test.rkt` "a dangling link is its target, and a link loop resolves to nothing" |
| R42 | `lisp/runtime/tests/package-test.rkt` "a link in a package's directory does not reach outside it" (the `.rkt` loader; the store and Elisp loaders share `guard-package!`) |
| R43 | unchecked |
| R44 | `core/src/net.rs::only_a_socket_of_the_owners_is_connected_to` (the uid of the file and of the peer; the swap between them unchecked) |
| R45 | `lisp-host/src/child.rs::tests::a_connection_is_taken_from_a_process_of_this_user` (this user's peer; another user's cannot be made in a test) |
| R46 | `core/src/net.rs::every_spelling_of_this_machine_is_local`, `::local_and_private_hosts_are_told_from_public_ones`, `::every_local_range_and_home_name_is_local` |
| R47 | unchecked |
| R48 | unchecked |
| R49 | `tests/integration/tests/sandbox.rs::a_sandbox_that_does_not_start_loads_its_packages_nowhere` |
| R50 | `lisp-host/src/host.rs::sandbox_tests::the_sandbox_names_only_its_own_packages_and_ids` (the floor principal; the descriptor and environment part by `sandbox::command`, R33) |
| R51 | `core/src/grants.rs::core_features_run_their_own_programs_only` (`fish` by name), `::caffeinate_runs_usr_bin_caffeinate_and_nothing_else` (by path) |
| R52 | `core/src/net.rs::tests::the_lisp_socket_takes_only_the_runtime_it_started` |
| R53 | unchecked (second pass, 2026-11-21) |
| R58 | `lisp/runtime/tests/package-test.rkt` "a module in a directory granted to a package is not a library, and is not loaded" |
| R59 | `lisp/runtime/tests/package-test.rkt` "a granted directory is one directory in every spelling the volume takes" (the guard's `real` and its question; the core's `Trust::resolve` was already `canonicalize`) |
| R60 | `core/tests/grants.rs::edoms_own_relays_are_refused_in_every_spelling` |
| R61 | `terminal/src/lib.rs::limit_tests::failed_accepts_back_off_from_100_ms_to_a_second` (the pause; the loops' use of it unchecked) |
| R62 | `tests/integration/tests/sandbox.rs::no_sandbox_runs_while_nothing_is_to_run_in_it`, `::a_sandbox_with_packages_is_waited_for_after_the_session_is_made`, `tests/integration/tests/use_package.rs::a_fetched_package_loads_in_the_sandbox_and_its_config_runs_in_the_owners_runtime` (started by the first load), `tests/integration/tests/sandbox.rs::a_sandboxed_runtime_starts_and_runs_a_guarded_packages_command`, `::the_sandbox_ending_leaves_the_owners_runtime_running`, `::a_place_a_guarded_package_starts_in_the_sandbox_is_held_by_the_os` |
| R63 | `lisp-host/src/host.rs::sandbox_tests::invokes_hooks_and_answers_go_to_the_runtime_that_owns_them`, `::a_run_command_of_the_other_runtimes_command_runs_there`, `tests/integration/tests/use_package.rs::a_fetched_package_loads_in_the_sandbox_and_its_config_runs_in_the_owners_runtime` |
| R64 | `lisp-host/src/route.rs::tests::ids_at_the_base_and_above_are_the_sandboxs`, `::a_hooks_handlers_are_split_between_the_runtimes`, `lisp-host/src/host.rs::sandbox_tests::the_sandbox_names_only_its_own_packages_and_ids` |
| R65 | `tests/integration/tests/sandbox.rs::the_sandbox_ending_leaves_the_owners_runtime_running` |
| R66 | `lisp-host/src/host.rs::sandbox_tests::a_file_is_served_only_under_a_grant`, `tests/integration/tests/sandbox.rs::elisp_file_functions_refused_by_the_os_ask_the_core` |
| R67 | `tests/integration/tests/sandbox.rs::every_known_way_out_of_the_guard_ends_at_the_os`, `::a_place_a_guarded_package_starts_in_the_sandbox_is_held_by_the_os`, and the spike's tests under R34 |

Untested before the fourth round (third pass, 2026-11-22): R58, R59, R60 wholly. The `ffi/unsafe` test of
the package tests loads it from the package's own directory only, never from a granted
one (R58); R39's test checks the exact names, not other spellings (R60).

Untested: R53 (second pass), R54 to R56 (third pass) wholly; R1, R2, R6, R13, R16, R17, R19, R20, R30, R37, R43, R47, R48 wholly (R49, R50
not built); R3, R8, R11 (order), R12, R14, R40 (writable roots), R44, R45 (another user)
in part.

### Tests to tag

These tests check a rule above but carry no `// spec: security/broker#Rn` (or `;; spec:`)
comment: `core/src/net.rs::a_page_reaches_what_its_principal_may` (R4),
`::every_spelling_of_this_machine_is_local` (R4, R46),
`::local_and_private_hosts_are_told_from_public_ones` (R4, R46),
`::every_redirect_is_checked_as_the_first_url_was` (R5),
`::http_goes_to_the_fetcher_and_files_to_the_file_system` (R7),
`::bodies_over_the_limit_are_refused` (R7, R8),
`::only_a_socket_of_the_owners_is_connected_to` (R9, R44),
edom-lsp's a_core_feature_runs_only_its_own_programs (R11),
`core/tests/principals.rs::programs_need_a_process_grant_whichever_feature_starts_them` (R11),
the distribution's an_untrusted_repository_runs_nothing_until_it_is_trusted (R11),
`tests/integration/tests/remote_control.rs::an_opened_file_starts_nothing_until_the_owner_acts` (R11),
`core/src/process.rs::relative_path_entries_are_left_out` (R14),
`::real_children_lead_their_own_session_and_git_does_not_prompt` (R15),
`lisp-host/src/child.rs::the_runtime_sees_only_edoms_and_the_installations_collections` (R21),
`::socket_dirs_are_fresh_private_and_removed` (R22),
`lisp-host/tests/spawn.rs` (R21),
`lisp/runtime/tests/package-test.rkt` (R23 to R29: every case named in the table above),
`lisp/runtime/tests/elisp-guard-test.rkt` "guarded code sees the environment without its secrets" (R26),
`lisp/runtime/tests/store-package-test.rkt` (R32),
`lisp/init/tests/remote-control-test.rkt` "it may not leave code behind" (R31),
`tests/integration/tests/sandbox.rs` (R33, R34, R36: each named above),
`lisp-host/src/sandbox.rs::the_profile_names_parameters_and_no_paths` (R34),
`::library_roots_are_store_paths_or_the_directory_above_lib`, `::a_file_that_is_not_mach_o_links_nothing` (R35).
Tagged already: `core/src/net.rs::a_socket_listened_on_is_private_and_one_in_use_is_refused` (R10),
`terminal/src/lib.rs::tests::a_private_socket_is_bound_beside_and_renamed_into_place` (R10),
`core/src/package/store.rs::tests::the_stores_git_runs_apart_from_the_owners` (R18),
`core/tests/grants.rs::a_guarded_package_runs_its_programs_in_the_owners_environment` (R38),
`::a_guarded_package_never_runs_edoms_own_relays` (R39).

Of the fourth pass's (2026-11-22): R68 to R74 untested. Of the tenth pass's (2026-11-24):
R78's `hook-functions` half is `lisp/runtime/tests/package-test.rkt::"a package's hook function reaches the owner's code only as the package"`;
its other doors (values `call-as-package` returns, a variable's value) untested.
| R75 | `lisp-host/src/host.rs::file_worker_tests::a_burst_of_renames_cannot_move_a_checked_write_out_of_its_grant`, `lisp-host/src/host.rs::file_worker_tests::a_queued_request_is_not_made_after_its_grant_or_runtime_goes` |
| R76 | `lisp-host/src/host.rs::file_worker_tests::resolving_a_brokered_path_does_not_hold_the_editors_thread` |

| Rule | Test |
|---|---|
| R68 | `lisp-host/src/host.rs::sandbox_tests::a_brokered_file_request_does_not_hold_the_editors_thread` |
| R69 | `lisp-host/src/host.rs::sandbox_tests::an_append_that_cannot_read_the_old_content_writes_nothing` |
| R70 | `lisp-host/src/host.rs::sandbox_tests::deleting_a_link_removes_the_link_and_not_its_target` |
| R71 | `lisp-host/src/host.rs::sandbox_tests::the_sandbox_says_loaded_only_what_it_was_asked_to_load` |
| R72 | `lisp-host/src/host.rs::sandbox_tests::a_runtimes_end_cancels_what_it_asked_the_other_to_run` |
| R73 | `lisp-host/src/host.rs::sandbox_tests::the_owners_end_leaves_the_sandboxs_prompt_open` |
| R74 | `lisp-host/src/host.rs::sandbox_tests::a_brokered_read_fits_one_reply_or_says_the_files_size` |

Step 2 (2026-11-26, SEC-0170):

| Rule | Test |
|---|---|
| R79 | `lisp-host/src/host.rs::net_tests::a_brokered_fetch_reaches_only_a_granted_host`, `::remote_evals_fetch_is_held_to_remote_controls_network_grant` (the redirect check is `NetAccess::fetch_as`'s, `core/src/net.rs` tests; the 8-at-once bound and the frame limit untested) |

Sixth pass (2026-11-23): R77 was untested; the choke point's remote checks were a backstop
no test isolates (remote-files §9, D64). Round 6:

| R77 | `core/tests/remote_files.rs::the_choke_point_refuses_a_hosts_code_untrusted_or_elsewhere`, `core/tests/remote_files.rs::a_terminal_on_a_host_passes_the_choke_point` |
| R80 | `core/src/fs/handle.rs::tests::a_handle_reaches_only_below_the_directory_it_opened`, `core/src/fs/handle.rs::tests::a_handle_makes_lists_renames_copies_and_removes`, `terminal/src/dirfd.rs::tests::a_link_at_a_name_is_not_followed`, `lisp-host/src/host.rs::sandbox_tests::a_link_swapped_under_a_handle_is_not_followed` (seen failing first) |
| R81 | `core/src/grants.rs::tests::a_file_grants_handle_is_its_packages_and_goes_with_the_grant`, `lisp-host/src/host.rs::sandbox_tests::a_revoked_grants_handle_stops_working`, `lisp-host/src/connection_matrix_tests.rs::every_cell_is_decided_by_the_connection_whatever_the_path` (`ReadAsFile`) |
| R82 | `tests/integration/tests/boundary.rs::a_package_cannot_use_a_siblings_grant_through_its_functions`, `tests/integration/tests/boundary.rs::remote_eval_runs_in_a_sandboxed_runtime_of_its_own` (both seen failing first) |
| R83 | `lisp-host/src/host.rs::sandbox_tests::version_controls_metadata_is_not_a_granted_file` (seen failing first: `.git/config` was written) |
| R84 | `lisp-host/src/host.rs::net_tests::a_granted_host_that_resolves_to_the_local_network_is_not_reached` (seen failing first: the rebound name was fetched), `core/tests/http.rs::the_real_transport_keeps_to_public_addresses_when_asked`, `core/src/net.rs::tests::a_packages_exchange_keeps_to_public_addresses` (seen failing first: the exchange reached the rebound name) |
| R85 | `lisp-host/src/session.rs::tests::a_runtime_reads_only_its_own_package_files` (seen failing first: every runtime's template read `~`); in part, see D41 |
| R86 | `lisp-host/src/connection_matrix_tests.rs::the_guard_of_the_shared_sandbox_is_sent_no_power` (seen failing first: the shared sandbox was sent PKG's `net` grant) |
| R87 | `lisp-host/src/host.rs::sandbox_tests::a_grant_taken_back_after_the_check_stops_the_job` (seen failing first: the read was made after the revoke) |
| R88 | `terminal/src/dirfd.rs::tests::no_link_on_the_way_and_no_second_name_is_followed` (seen failing first: the link on the way was followed) |
| R89 | `lisp-host/src/sandbox.rs::tests::a_programs_profile_runs_only_it_and_its_interpreter_and_reaches_no_network`, `::a_program_never_reads_the_root_or_a_directory_holding_the_home`, `::a_set_user_id_interpreter_is_refused`, `tests/integration/tests/runtimes.rs::the_program_is_confined_by_seatbelt_and_inherits_nothing` (seen failing first with the network, `/private/etc` and exec allowed), `::a_script_runs_under_the_interpreter_its_hash_bang_line_names`, `::only_the_trusted_bytes_run_and_a_bad_runtime_field_is_refused`, `::an_interpreter_of_the_packages_own_is_refused` |
| R90 | `tests/integration/tests/runtimes.rs::a_program_runtime_is_refused_what_its_manifest_does_not_grant` |
| R91 | `tests/integration/tests/runtimes.rs::a_program_that_floods_its_connection_never_holds_up_the_editor` |
| R92 | `tests/integration/tests/runtimes.rs::a_program_that_exits_stops_its_runtime_and_nothing_else`, `::a_program_that_is_silent_or_speaks_garbage_does_not_load` |
| R93 | `tests/integration/tests/runtimes.rs::the_program_is_confined_by_seatbelt_and_inherits_nothing` (`stat` and `homestat`, seen failing first with every path's metadata allowed), `lisp-host/src/sandbox.rs::tests::a_programs_profile_runs_only_it_and_its_interpreter_and_reaches_no_network`, `::the_directories_above_are_each_named_once` |

 R24's question asked from the file worker
(`file_asks`, `ask_file_grants`, `lisp-host/src/host.rs:851`, `:1547`) is untested: the
tests' `serve_file` (`host.rs:2833`) asks directly.

## 10. Divergences

- **D1–D3** Resolved: a guarded package's environment (R38, SEC-0110); the module
  comments of `process.rs`, `net.rs` and `fs.rs` say what is checked; a socket is 0600 from
  the moment it can be reached (R10).
- **D4** The unsandboxed runtime process inherits the editor's whole environment (less
  `PLT*`, R21); only guarded code's view is filtered (R26). Owner code, and a way out of
  the guard, see every secret the environment holds.
- **D5** `readable-roots` includes the user's Racket add-on directory
  (`find-system-path 'addon-dir`) even though the runtime starts with `-U`; a guarded
  package may read it.
- **D6** The Racket runtime's profile allows `file-read-metadata` of every path (SEC-0108
  says so): a sandboxed runtime learns whether any file exists, and its size and times. A
  program runtime's no longer does (R93, decision 0198). Narrowing `runtime.sb` the same way
  was tried and broke elisp-lite: `file-exists-p`, `file-readable-p`, `file-directory-p`,
  `file-attributes` and `insert-file-contents`'s check that its file exists stat the path
  in the runtime, and a path the owner granted is reached through the core's broker
  (`file` requests: read, write, list, ...), which has no metadata operation, so a granted
  file outside the sandbox's own directories looked missing
  (`tests/integration/tests/sandbox.rs::elisp_file_functions_refused_by_the_os_ask_the_core`
  failed with `file-missing`). Racket itself started and ran every other sandbox test under
  the narrowed profile. To narrow it: a `metadata` operation on the `file` request,
  decided as reads are, and elisp-lite's predicates asking it when the stat is refused.
- **D7** Resolved (security round 2): `readable-roots` leaves out a root that holds the
  home directory, `/Users`, `/private` or `/tmp`, or that others may write, and the add-on
  directory (whose existence alone may be asked about, as `planet/config` does).
- **D8** Resolved (security round 2), reproduced in part: `normalize-path` follows a
  dangling link whose target's directory exists, but raises when it does not, and `real`
  then returned the unresolved path; it also missed a link given with a trailing slash by
  `split-path`. `real` now follows such a link by hand (at most 32), and a path it cannot
  resolve (a loop) is refused.
- **D9** Resolved (security round 2): `guard-package!` (every loader's) refuses a package
  whose directory holds, outside `.git`, a link out of it, or more than 20000 entries to
  check.
- **D10** R43: only remote control's `eval` has a custodian with a memory limit
  (`lisp/init/remote-control.rkt:127-129`); a guarded package's threads and memory are
  bounded by nothing but the runtime's.
- **D11** Resolved (security round 2): `Spawned::accept` refuses a peer of another uid
  (`net::peer_is_own_user`) and closes the listener with its socket file after the one
  connection.
- **D12** Resolved (security round 2): `is_local_host` holds for the ranges and names R46
  lists (the web view's guard's IPv4 ranges likewise).
- **D13** R47: `NetAccess::check` allows anything to a page that is not `http(s):`
  (R4's last case, `core/src/net.rs`, `Subresource`).
- **D14** R48: no bound or character check is applied to a provider's environment
  (`core/src/process.rs:568-576`, `apply_env`).
- **D15** R51 (from [processes](../platform/processes.md) D14): R11 says `PROGRAM` is compared
  as the command names it; a core list's file names match by file name
  (`core/src/grants.rs:399-402`). R51 states what holds.
- **D17, D18: resolved on 2026-11-22 (branch `data-and-packages`).** D17 (R54):
  `FileSystem::remove_tree`, which `RealFs` does with `std::fs::remove_dir_all` after an
  `lstat` of the top; `copy_below` makes a link below the top again as a link
  (`FileSystem::copy_link`). D18 (R55): `write_atomic_here` (from `leftovers`) replaces a
  link at the name instead of writing through it. D19's lines are bounded in the code
  (`jsonrpc::MAX_MESSAGE`, `EXCHANGE_ANSWER_LIMIT`).
- **D21 (R54, unsure).** `copy_tree` copies its top as what it points to when the top is a
  link, as `spec/packages/dired.md#R43` and `spec/core/files.md`'s `copy-this-file` say (the
  owner named it); R54 says a link at the top too is copied as a link. One of them is to
  change: the owner's call.
- **D17** (third pass, from the packages' second pass) R54: `remove_tree`
  (`core/src/fs.rs:404-418`) checks whether a path is a link or a directory and then acts
  on the path's text, so a link swapped in between is followed; `copy_tree` and
  `copy_below` (`fs.rs:425-440`) copy a link as its target, and refuse a directory link
  only below the top. Found by reading.
- **D18** (third pass) R55: `write_atomic_mode` (`core/src/fs.rs:485-495`) canonicalizes
  the name, so it follows a link there, and no variant refuses one. Found by reading.
- **D19** (third pass) R56: `core/src/net.rs` reads lines without a bound (`read_until` and
  `read_line` at `:1028`, `:1230`, `:1800`): a peer that never sends a newline grows the
  buffer without limit. Found by reading.
- **D20** (third pass) D10 here and [runtime](../lisp/runtime.md) D8 are the same gap (no
  memory limit for a guarded package); runtime D8 is where it is tracked.
- **D16** Resolved (security round 3, SEC-0139), reproduced: the host takes the runtime's connection only from the process it spawned (`peer_is_process`, `LOCAL_PEERPID` in `terminal/src/sys.rs`), besides the user check. Tested: `core/src/net.rs::tests::the_lisp_socket_takes_only_the_runtime_it_started`. As first found: R52, R53: the unsandboxed runtime is reached through `DIR/lisp.sock` in a fresh
  0700 directory whose path is passed as `--socket PATH` (`lisp-host/src/child.rs:183-195`).
  `spawn`'s accept loop takes the first peer of the user's uid
  (`lisp-host/src/child.rs:276-290`, `peer_is_own_user`), with no check of its pid and no
  token, so any process of the user that connects before the child becomes the runtime,
  with the owner's rights, and the real child's connection then fails. The sandboxed path
  (`:203-215`, a socket pair) is not used by the app (R37).

Third pass (2026-11-22). Checked against the code: D16 (`peer_is_process`,
`lisp-host/src/child.rs:289`), D17 (`RealFs::remove_tree` removes a directory with
`std::fs::remove_dir_all` after an `lstat`, `core/src/fs.rs` in `impl FileSystem for
RealFs`), D19 (`jsonrpc::MAX_MESSAGE`, `EXCHANGE_ANSWER_LIMIT`, `core/src/net.rs:865-869`, read
through `take` at `:1037-1043`) hold. R56 says 64 KiB for a status or header line; the RPC
line bound is 64 MiB (`:865`), so R56's number and the code differ for the language
servers' lines (a bound either way).

- **D22 Resolved (SEC-0149), reproduced:** `guarded-loader` sends only an installation module (`installation-module?`) to `declare-library!`; any other file outside the package's own directory is refused ("load: package P may not load PATH: a guarded package loads modules only from its own directory and the Racket installation"). Reproduced before the fix: a package granted a directory loaded a module there that called `getpid` through `ffi/unsafe`. Tested: `package-test.rkt` "a module in a directory granted to a package is not a library, and is not loaded". As found: (security, R58) `guarded-loader` (`lisp/runtime/package.rkt:358-365`) loads a
  file under the package's inspector only when its *unresolved* path is under the
  package's directory; any other file, a file in a directory granted to the package
  included, goes to `declare-library!` (`:335-350`), which declares it with
  `runtime-inspector` (`:346`) after `check-library-for-guarded!` (`:861-868`), which
  refuses only the GUI libraries. The read is allowed by the guard for a granted directory
  (`make-guard`'s `granted-dir?`, `:217-221`). So a guarded package with a `file` grant
  that lets it write somewhere can declare a module of its own with the runtime's
  inspector, and from it use `ffi/unsafe` and the protected exports of `runtime/`. With
  the store's loader in place (`install-store-guard!`, `:822-851`) the same file takes the
  last branch (`:851`) under the inspector `declare-library!` set. Found by reading; not
  reproduced (no `raco` in this pass).
- **D23 Resolved (SEC-0156), reproduced:** the guard's `real` takes each existing path's stored spelling from `realpath(3)` (through the FFI in `runtime/package.rkt`), so a grant of `notes` covers `NOTES/x.txt` on a case-insensitive volume, and a refusal asks about the directory in that spelling, links followed. `guarded-loader`'s own-directory test and `check-declare-name!` still compare unresolved paths: another spelling of a package's own file is refused (fail closed, R58). As found: (R59) The guard's `real` (`lisp/runtime/package.rkt:108-133`) resolves links
  with `normalize-path`, which keeps the spelling it was given, and `path-under?`
  (`:93-97`) compares components exactly; `guarded-loader`'s test (`:360`) and
  `check-declare-name!` compare unresolved paths. A granted or own directory reached by
  another case or normalization is refused (fail closed), and the question then names the
  unresolved parent (principals D3), so granting it can ask again. `package-of-path`
  (`:142-152`) answers `#f` for such a spelling of a guarded package's file, so a file of
  its directory loaded by that spelling is not counted as its code (SEC-0092). The core's
  `Trust::resolve` uses `std::fs::canonicalize` (`core/src/trust.rs:56-83`), which on
  macOS gives the stored spelling for what exists.
- **D24 Resolved (SEC-0155):** `guarded_program` compares the program's file name, and for a path the name of the file it resolves to (links followed), with `OWNER_ONLY_PROGRAMS` ignoring ASCII case; the names hold no letter Unicode case folding maps another character to, and NFC leaves ASCII as it is, so that is every spelling a case-insensitive volume takes. A copy under another name stays R69 of processes'. As found: (R60) `guarded_program` (`core/src/process.rs:694-712`) compares the file name
  with `OWNER_ONLY_PROGRAMS` (`:690`) exactly: `EDOM-PTYD` passes the check, and on a
  case-insensitive volume runs `edom-ptyd` once a grant for that string is given.
- **D26 (R66).** The sandbox has no brokered network: no control-Lisp or elisp-lite
  function reaches the network, and a Racket package's `tcp-connect` is refused by the OS
  whatever its `net` grant. A `fetch` request through `NetAccess::fetch_as` (with
  `CoreHosts` of the package's granted hosts) is the next step. Writes to a package's own
  directory, which the in-process guard allows, fail in the sandbox: the store is read-only
  there.
- **D27 (R62, R67).** One sandbox holds every guarded package: an escape of the in-process
  guard inside it reaches what any package in it was granted (files the core serves under
  each one's grants are checked per principal, so this is the in-process guard's claim of
  the principal, R50's floor aside), and the others' memory. One sandbox per package costs
  a runtime each (`docs/design/measurements.md`, 2026-11-22); packages with process grants
  are the first candidates for one of their own. A sandbox that stops reading holds the
  owner runtime's process output too (R63's last sentence) until it reads or dies. Brokered
  file requests are served on the editor's thread.
- **D25 (R61).** Resolved (fourth round): `edom-ptyd`'s, remote control's and the edit server's accept loops wait after a failed `accept` (`edom_terminal::AcceptBackoff`: 100 ms, doubling to 1 s, none for `EINTR`), and start again from 100 ms after one that succeeds. As found: `edom-ptyd`'s accept loop (`terminal/src/ptyd/server.rs:311-316`) goes
  on at once after a failed `accept` (`let Ok(stream) = stream else { continue }`), as
  remote control's and the edit server's do (remote-control D13).

Fourth pass (2026-11-22). Checked against the code: D22 (`installation-module?` before
`declare-library!`), D23 (`stored-spelling` through `realpath(3)`,
`lisp/runtime/package.rkt:113-139`), D24 (`owner_only_name`, `core/src/process.rs:696-700`,
and the resolved file's name, `:713-718`) and D25 (`AcceptBackoff` in
`terminal/src/ptyd/server.rs:313`, `core/src/remote_control.rs`, `core/src/edit_server.rs`)
hold, and their cited tests exist. R64's refusals are made for `subscribe`, `unsubscribe`,
`advise`, `unadvise` and `read-from-minibuffer` (`check_own_id`,
`lisp-host/src/host.rs:421-426`, used at `:1770`, `:1792`, `:2033`, `:2094`, `:2142`);
`route.rs::tests` checks only `Role::of_id` and that empty queues stay empty, not a
refusal (the host's `sandbox_tests` do). R65's withdrawal of only the sandbox's prompts is
`lisp_reads_gone_from(SANDBOX_ID_BASE)` (`host.rs:1307-1312`). None reopened.

- **D28 (R68).** Reopened in part (fifth pass, 2026-11-22): the path is still resolved on the editor's thread (D36). Resolved (round 5, 2026-11-22): the grant is checked on the editor's thread (`check_file`) and the request made on one worker thread per host (`run_file`, `edom-lisp-files`), in arrival order, its reply queued on the connection when done; 64 may wait, past that one is refused (SEC-0160). As found: `serve_file` (`lisp-host/src/host.rs:2598-2709`) is called from `serve`
  on the editor's thread (`:2421-2431`) and reads, writes with flushes (`write_atomic`),
  lists up to 100,000 names or deletes there, synchronously. The pump slice is looked at
  only between messages (`:781-785`), so one request holds the thread for as long as the
  file system takes. Found by reading (D27's last sentence named it; this is the rule).
- **D29 (R69, data loss).** Resolved (round 5, 2026-11-22): `append` fails with the read's error unless the file is missing (`too-large` naming the 8 MiB bound for a longer one); the file is left as it was. As found: `append` reads the old content with `if let Ok(mut old) =
  files.read(&real, MAX_BROKERED_FILE)` (`lisp-host/src/host.rs:2676-2679`) and goes on with
  the new bytes alone on any error, then `write_atomic` replaces the file (`:2688`). A
  guarded Elisp package's `append-to-file` or `(write-region ... t)` on a log of more than
  8 MiB in a granted directory (`TooLarge`), or on a file it may not read, replaces the log
  with the appended text. Found by reading.
- **D30 (R70, data loss).** Resolved (round 5, 2026-11-22): `delete` is checked and made on the name given, its directory resolved and not the last component, so a link is removed and its target kept. As found: `serve_file` resolves the whole path with `canonicalize`
  (`lisp-host/src/host.rs:2621`) and `delete` removes the result (`:2696-2699`): deleting a
  symbolic link in a granted directory whose target is in a granted directory removes the
  target file and leaves the link. A dangling link (Emacs's lock files `.#NAME`) does not
  resolve, so it is the link that is removed (`:2623-2630`). Found by reading.
- **D31 (R71).** Resolved (round 5, 2026-11-22): the sandbox's host takes `package-loaded` only for a name in `loading_packages` (sent `load-package`, not yet answered); any other is logged and nothing done. As found: `PackageLoaded` (`lisp-host/src/host.rs:2239-2247`) takes any name:
  `loading_packages.remove` is not checked, and for the sandbox `note_loaded` queues a
  `run-config` of that name to the owner's runtime (`route.rs` `note_loaded`,
  `session.rs:407-415`), or, with an error, `package_loaded(name, Err)` fails a package the
  owner's runtime holds. A sandboxed runtime that sends its own frames (an escape of the
  in-process guard, D27) can run any declared package's `#:config` early, as the owner,
  and mark another package loaded or failed. Found by reading.
- **D32 (R72).** Resolved (round 5, 2026-11-22): when one runtime has ended and the other runs, `Session::pump` cancels each forward the gone one asked the other to run (`LispHost::cancel_forwards`, `cancel` once per invoke). As found: On the sandbox's end, `notice_sandbox_end` (`lisp-host/src/session.rs:422-443`)
  leaves the role and `forget_forwards` (`route.rs`) drops only forwards not yet sent and
  answers not yet taken; the owner's host keeps running a forward the sandbox asked for
  (its `live` entry, `forwarded: Some`), as the guarded principal, until it ends by itself.
  The same holds the other way for the owner's end. Found by reading.
- **D33 (R73).** Resolved (round 5, 2026-11-22): while a sandbox shares the queues, the owner's end withdraws only prompts and answers below 2^40 (`Editor::lisp_runtime_gone_below`). R73's last sentence (a sandbox prompt withdrawn for any reason answered `quit`) is left: the only other withdrawals are of a command that is gone or of both runtimes at `reload-init`. As found: The owner's host's `runtime_gone` calls `editor.lisp_runtime_gone()`
  (`lisp-host/src/host.rs:1307-1310`), which clears every prompt and answer
  (`core/src/editor.rs:2891-2896`, `forget_lisp_reads`, `core/src/lisp_read.rs:399-404`),
  the sandbox's included; `lisp_read_withdraw` queues no answer (`lisp_read.rs:344-360`),
  so a sandbox command waiting on its prompt waits until `restart-lisp`. Found by reading.
- **D34 (R74).** Resolved (round 5, 2026-11-22): a read keeps the 8 MiB bound and counts the reply's size as sent (one byte, two for a byte above 127 or an escaped quote, backslash or `\n` `\t` `\r`, ten for any other control character); a file whose reply would not fit a frame fails with `too-large` naming the file's size and the reply's. R74's "the bound MUST be one that the reply fits" assumed two bytes a byte at most; control characters take ten, so a bound that always fits would be 1.6 MiB, and the file's own size is what is said instead (SEC-0160). As found: A read answers the bytes as a Latin-1 string (`host.rs:2669-2672`): a file
  of 8 MiB with bytes above 127 is up to 16 MiB of UTF-8 before the frame's escapes, and
  `send` then replaces the reply with `too-large` "the reply (N bytes) exceeds the maximum
  frame size" (`host.rs` `send`), which does not say the file's size. Binary files of more
  than about 5 MiB fail so. Found by reading.

Fifth pass (2026-11-22). Rechecked D29 to D34 against the code: the fixes are there
(`run_file`, `lisp-host/src/host.rs:2984-3097`; `PackageLoaded`, `:2378-2392`;
`cancel_forwards`, `:1222-1240`; `latin_1_reply_len`, `:2965-2976`, which matches the
writer's escapes, `protocol/src/sexp.rs:143`). D28 is reopened in part (D36).

- **D35 (R75, security).** Resolved (remote fixes, 2026-11-22): the editor's thread checks only a request's form (`parse_file_request`); the worker resolves its paths and checks its grant against the grants as they are then, just before making it (`check_file_request`), makes nothing once the runtime ended (the worker's stop flag and the closed connection), and grants found missing are asked about at the next pump. As found: The grant is checked and every link resolved on the editor's
  thread when the request arrives (`check_file`, `lisp-host/src/host.rs:2797-2926`), and
  the resolved path is made later on the worker (`make_file_request`, `:1450-1500`;
  `run_file`, `:2984`) with nothing checked again. Requests queued together are all
  checked before the first runs, so a rename earlier in the queue can put a link that
  already exists under the granted directory in the place of a directory a later write
  was checked under; `run_file`'s `write_atomic`, `remove_file`, `create_dir` then follow
  it out of the grant. The sandbox cannot make a link in a granted directory itself
  (`make-symbolic-link` is not brokered, `lisp/elisp-lite/files.rkt:488-492`, and Seatbelt
  refuses it there), so the attack needs one there already. Before round 5 the check and
  the use were one step on the editor's thread, which no other brokered request could
  come between. The worker also makes requests whose runtime has gone (its replies are
  dropped by the closed outbox, `lisp-host/src/conn.rs` `send_on`) and requests the owner
  has since revoked. Found by reading.
- **D36 (R76, R68; D28 reopened in part).** Resolved (remote fixes, 2026-11-22): resolving is done on the worker with the check (D35). `route_package_loads`' canonicalize of each load's directory is still on the editor's thread. As found: `check_file` resolves the requested path,
  its directory or, for `make-directory` with parents, each of its ancestors with
  `FileAccess::canonicalize` on the editor's thread (`lisp-host/src/host.rs:2849-2878`,
  `:2894`): on a network or iCloud volume that stopped answering, `realpath` waits as long
  as the read R68 moved off the thread. The test cited for R68
  (`a_brokered_file_request_does_not_hold_the_editors_thread`, `host.rs:4079`) stalls
  only `read` (`Stalls`, `:4011-4045`; its `canonicalize` answers at once), so it does not
  see this. `route_package_loads` also canonicalizes each load's directory on the editor's
  thread (`lisp-host/src/session.rs:556-558`), once per load. Found by reading.
- **D37 (R77, R11; sixth pass).** Resolved (round 6, 2026-11-23): a terminal on a host passes `ProcessAccess::check` before anything is sent (remote-files D54), and the remote refusals are tested on their own (remote-files D64). As found: `terminal-run` and `terminal` in a remote directory start
  their shell in the host's daemon without the choke point (remote-files D54), and the
  choke point's remote trust and other-identity refusals are untested on their own
  (remote-files D64). Found by reading.

### Seventh pass (2026-11-24)

D37 holds for the choke point: `remote_terminal_check`
(`core/src/terminal/remote.rs:584-600`) runs before anything is sent to a host. The trust
it checks for a terminal's command line is the directory's text, not the host's
resolution of it, which remote-files D70 records against remote-files R192.

### Ninth pass (2026-11-24)

No divergence of this file was marked resolved in round 8. The round-8 change to the host's
`query` arm (`lisp-host/src/host.rs:2026-2029`) gives the sandbox's unnamed queries R50's
floor, as every other request already had. The host's fallbacks were read one by one:
`floor`, `package_principal`, `request_principal`, `process_request_principal` and the
forwarded invoke's principal (`:433-438`, `:516-521`, `:1790-1806`, `:2760-2771`, `:912`)
all end in `floor()`, which never names the owner in the sandbox. In the owner's runtime
`floor()` is the owner, and the requests that carry no package are principals D26.

- **D38. Tests that do not cross the boundary (R38, R39, R60, R77; medium).** These hold
  what a guarded package's or a host's programs may be, but their tests call
  `Editor::start_process` (`core/tests/grants.rs`) or the remote choke point
  (`core/tests/remote_files.rs`) with the principal built by hand. No test sends a
  `process-start` with an `env` (R38) or naming `edom-ptyd` (R39, R60) from a runtime
  through the host, where the claimed package becomes the principal
  (`lisp-host/src/host.rs:2530-2563`), nor starts a terminal on a host from a guarded
  package's command (R77). R11 has one such test, for remote control
  (`tests/integration/tests/remote_control.rs`). Found by reading.

### Tenth pass (2026-11-24)

- **D39. A guarded control-Lisp package's procedure reaches the owner's code raw (R78;
  low, guard-only).** `hook-functions` answers the owner's code every hook entry's
  procedure as it was added (`lisp/runtime/api.rkt:904-911`), and `call-as-package` returns
  a guarded call's values as they are after the result checkers, of which there is one,
  Elisp's `claim-lambdas!` (`lisp/runtime/package.rkt:528-531`,
  `lisp/elisp-lite/data.rkt:536`). A control-Lisp package's closure that the owner's code
  then calls runs in the owner's thread with the owner's guard, inspector and
  `current-package`. It needs the owner's code to call it (an init file that runs a hook's
  functions itself, or uses what a package's function returned). Found by reading
  ([principals](principals.md) D39).
- **D40. A program is started for the command's package (principals R60; high).** The
  choke point is told `Principal::Lisp` of the invoke's command's package whatever
  principal the invoke runs for (`lisp-host/src/host.rs:2785-2800`), and R11's on-behalf
  principal is unset while the host serves a Lisp invoke; stated in full as
  [principals](principals.md) D32.

### Round 10 (2026-11-25)

- **D39** Resolved in part: `hook-functions` hands the owner's code another package's
  function wrapped by `principal-procedure`, and `remove-hook` of what it handed out
  removes it. Values a guarded call returns (other than Elisp's claimed lambdas) and
  variables' values still reach the owner's code raw. Tested by R78's test.
- **D40** Resolved: see [principals](principals.md) D32 (SEC-0167).

### Step 1 (2026-11-25, SEC-0169)

- **D39** and **R78** Moot in the owner's runtime: no guarded package's procedure is there
  to reach the owner's code. They still hold inside the sandbox, between its packages.

### Step 2 (2026-11-26, SEC-0170)

- **D26** Resolved: the network is brokered (R79), so a `net` grant means something in a
  sandboxed runtime; Seatbelt still refuses the runtime's own sockets. elisp-lite has no
  network function yet (`url-retrieve` stays out, its unsupported list), so it is control
  Lisp's `fetch-url` alone.
- **D27** Resolved for what is worth taking: each package with powers runs alone
  ([principals](principals.md#R73)); the packages that share the sandbox hold no power, so
  an escape of the guard among them reaches their edits, queries and memory only. Between
  them the in-process guard is still the only layer.
- **R50** Built for all three connections (see R50's note).

### Eleventh pass (2026-11-26): the permission model attacked

The descriptor walk of R80 held every attack on it: `..`, absolute names, links at the
last and intermediate names, the granted directory renamed, case and Unicode spellings,
listings, writes through `renameat`, `RENAME_NOREPLACE` and `O_EXCL`, one descriptor per
grant or pick. What follows is around it.

- **D27** Reopened: see [principals](principals.md) D54. A package with powers is loaded
  as a copy in the shared sandbox when a powerless one needs it, and its powers are live
  there, so a sibling uses its process grant with no escape of the guard.
- **D41 (R85, P10; moderate).** Every sandboxed runtime reads the directory of every
  `--package` file: `sandbox_config` adds each one's parent to `read_dirs`
  (`lisp-host/src/session.rs:78-100`), the template of every runtime (`:128-129`), and
  `alone_config` copies them into each powered runtime (`lisp-host/src/sandboxed.rs:384-415`).
  `edom --package ~/x.el` lets the shared runtime and each powered one read all of `$HOME`,
  `~/.ssh` among it, held back by the in-process guard alone; a powered runtime with a
  `net` grant that escapes it sends them out. The eval runtime clears its read directories
  (`session.rs:1563`).
- **D42 (R86, P10; minor).** Saved `net` and `file` grants are sent with a package's load
  whatever its placement (`core/src/package/use_package.rs:2407-2418`) and installed in its
  guard (`lisp/runtime/package.rkt:1085-1087`); `send_grants`
  (`lisp-host/src/host.rs:944-960`) does not filter shared packages either. The shared
  runtime's guard allows what the core refuses; Seatbelt bounds it to `read_dirs` (the
  store, and D41's).
- **D43 (R83; serious).** A `file` grant on a trusted directory lets a package write
  version control's configuration, which edom's own features then run as the owner: see
  [grants-trust](grants-trust.md) D26.
- **D44 (R84, R79; moderate; principals D52 raised).** A package's usual `net` grant is its
  own domain, which its author can rebind in DNS to 127.0.0.1 or a LAN address; the fetch
  then reads unauthenticated local services (development servers, a model server, a
  router). R79 checks the host name, not the address connected to (already noted as
  uncovered in this file's Security section).
- **D45 (R87; minor).** A `FileJob` holds an `Arc` of the handle
  (`lisp-host/src/host.rs:3892-3906`, `run_file`), so a revoke that lands between
  `check_file_request` and `run_file` does not stop that one operation.
- **D46 (R88; minor).** `open_dir_handle` canonicalizes then opens, following links on
  intermediate names (`core/src/fs/handle.rs:102-108`; `DirFd::open` has `O_NOFOLLOW` on
  the last name only); swapping one needs write access above the grant, which packages
  lack. `open_read` does not check `st_nlink` (`terminal/src/dirfd.rs:85-99`): a hard link
  inside a grant reads a file outside it, but the handle API makes no links, so only a
  program grant (owner-equivalent already) could plant one.
- **D47 (minor; processes R75).** A guarded `process-start` with no `dir` runs in the
  editor's working directory with no trust check (`lisp-host/src/host.rs:3546-3552`): an
  app started from a terminal in an untrusted repository applies that repository's
  configuration to the program.

### Eleventh pass, fixes (2026-11-27)

- **D43** Resolved (SEC-0173) with [grants-trust](grants-trust.md) D26: `Grants::file_handle`
  refuses a handle to write below a granted directory through a name in `VCS_METADATA`
  (`.git`, `.jj`, `.hg`), so hooks, `core.fsmonitor` and a worktree's `.git` file are not
  the package's to change. The native file commands a guarded principal runs (principals
  R32) do not reach the broker's handle and are not covered by this check (D6 narrowed).
- **D41** Resolved in part (SEC-0173): the template every sandboxed runtime starts from
  holds no `--package` file's directory, so each runtime reads only its own files'
  directories (the shared sandbox those of the shared files, a powered runtime its
  package's); and a `--package` file whose directory is the home directory or above it
  does not load, said ("... not loaded: a sandboxed runtime reads a package's whole
  directory, and this one is your home directory or above it; put the file in a
  directory of its own"). Not built: R85's copy of a `--package` file into the runtime's
  data directory. The runtime names a `--package` package by its path and lists its
  directory while it loads it, so a copy would change the name grants are kept under; a
  `--package` file in `~/src/x/` still opens `~/src/x/` to its runtime.
- **D42** Resolved (SEC-0173): `send_grants` sends no `net` or `file` grant of a package
  the grants mark as sharing the sandbox, and its `load-package` carries none; the shared
  sandbox's guard defers what it refuses to the core (R82), which decides picks.
  Tested by R86's test.
- **D47** Resolved (SEC-0173): a guarded principal's `process-start` with no `dir` is held
  to trust of edom's working directory, where it runs, as one with a `dir` is; the root
  directory (the app's, as macOS starts it) holds no project and is not checked, so that
  no question asks the owner to trust `/`. Tested by processes R75's test.
- **D45** Resolved (SEC-0173): a `DirHandle`'s copies share a closed flag, which
  `forget_handles` sets on every handle whose grant is no longer held; each access through
  a closed handle is refused ("DIR: its grant was taken back"), so a job checked before a
  revoke stops when it runs. A grant for one use that was used keeps its handle open until
  the next revoke of any grant closes it, which may refuse a job of it still in flight then.
  Tested by R87's test.
- **D46** Resolved (SEC-0173): `DirFd::open` opens a granted directory name by name from
  `/`, each with `O_NOFOLLOW` (the portable form of `O_NOFOLLOW_ANY`), after the core has
  resolved its links, so a link swapped in above it is refused; `open_read` refuses a
  regular file with more than one name. R88's "unless the grant says so" is not built: no
  grant says so yet. Tested by R88's test.
- **D44** Resolved (SEC-0173): `NetAccess::fetch_as` makes a package's fetch with
  `Fetcher::fetch_public` unless its grant names the local host or address itself; the
  real transport connects through a resolver (`public_addresses`) that drops every address
  on this machine or the local network (`is_local_ip`), asked by `ureq` at each connection,
  so the address checked is the one connected to, at every hop of a redirect. A transport
  that cannot keep to public addresses refuses. `exchange_as` is not covered (no package
  makes exchanges).

### Fix round 11b (2026-11-27, SEC-0174)

- **D44** Resolved further (SEC-0174): `NetAccess::exchange_as` keeps a package's exchange
  to public addresses as `fetch_as` keeps its fetch (`keeps_to_public`, one rule for both),
  through `Fetcher::exchange_public`, which the real transport makes through the same
  resolver (`public_addresses`) and a transport that cannot keep to public addresses
  refuses. Tested by R84's tests.
- **D41** Left (SEC-0174): R85's copy of a `--package` file is not built. A Racket
  `--package` file is a module whose siblings it `require`s by relative path (a
  directory package is Elisp only), so a copy of the file alone breaks every multi-file
  Racket package (the tests' place package loads `place-worker.rkt` beside it), and a
  per-file read rule breaks them the same way. A copy of what a package needs would need
  the package to list its files, which `--package` packages do not. What holds: no runtime
  reads another's `--package` directories, and a file in the home directory or above it
  does not load (round 11). Risk: moderate as before for a `--package` file kept in a
  directory with other secrets (`~/src/x/.env`), which the package's runtime can read and,
  with a `net` grant, send.
