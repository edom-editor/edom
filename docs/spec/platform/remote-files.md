# Remote files

Specification of files and programs on other machines, reached as TRAMP reaches them:
remote file names, the connection to a host (shared with remote terminals), the agent on
the host and its file and program services, visiting, saving, auto-save, auto-revert,
directories, completion, projects, programs run on the host, the session, credentials and
trust. Written 2026-11-22 as a design (decision 0167); phase 1 (names, the connection, the
agent's files service, remote buffers, directories, completion, the session, trust and grants
with hosts) was built the same day (decision 0168), and phase 2 (the exec service, the
process choke point's remote runner, version control, the pickers, `:!`, `terminal-run` and
terminals in a remote directory) too (decision 0170): §9 says which rules their tests check
and §10 what they do differently or not yet. Language servers, envrc and agda on hosts
(§4.12's R98 to R104) are phase 3. Why it is so: `docs/design/remote-files.md` and decisions 0167 and 0168 in
`docs/design/decisions.md`.

## 1. Scope

In scope:

- Remote file names: their syntax (Emacs's TRAMP syntax, including multi-hop), parsing,
  the canonical form, quoting a local name, and what a name that looks remote means.
- The connection to a host: the one ssh process per host, version 2 of the mux and its
  services, the identity of a host, ssh's questions, the connection's states, reconnecting,
  `tramp-cleanup-connection`.
- The agent: the `files` and `exec` services of `edom-ptyd --mux` on the host, their wire
  format, versions and bounds.
- What a remote buffer is: visiting, reading, saving, reverting, auto-save, recovery, the
  per-file undo history, auto-revert, its states.
- Directories (dired's listing and operations), file-name completion, recent files and
  projects on a host.
- Programs on a host: the choke point's remote runner and what each feature that runs
  programs (vc, magit, majutsu, the pickers, envrc, lsp, agda, terminals, evil's `:!`,
  `terminal-run`) does with a remote directory.
- Remote buffers in the session file; credentials; trust and grants with hosts.

Not in scope:

- The terminal daemon, its protocol and remote terminals as such:
  `spec/platform/terminals.md`. This file says what changes for terminals: the shared
  transport (R20), the mux's version 2 (R31), and terminals in a remote directory (R106).
  When this is built, terminals' [R91](terminals.md#R91), [R92](terminals.md#R92) and
  [R97](terminals.md#R97) are to be revised to match R20 to R31.
- Local visiting, saving and auto-revert: `spec/core/files.md`. A remote buffer follows it
  except where a rule here says otherwise.
- The choke point's checks, grants and trusted directories: `spec/security/broker.md`,
  `spec/security/grants-trust.md`, `spec/security/principals.md`. This file says how hosts
  enter them.
- What each package does with a program's output, beyond the paths in it.
- Installing the agent on a host, the SFTP fallback, `sudo`/`su`/`doas` hops and other
  methods: designed as later phases (`docs/design/remote-files.md`), not specified.

## 2. Terms

- **Host**: another machine reached by ssh. **Here**: the machine edom runs on.
- **Remote file name** (or remote name): a file name that names a file on a host, written
  `/HOPS:LOCALNAME` (R1).
- **Hop**: `METHOD:[USER@]HOST[#PORT]`; a name has 1 to `HOPS_MAX` = 4 hops, separated by
  `|`. The **last hop** is the host the file is on; the others are jump hosts.
- **Local name** (TRAMP's *localname*): the absolute path on the last hop, after the
  hops' `:`.
- **Connection**: edom's state for one host identity (R9): the ssh process, its mux, its
  channels, caches and watches.
- **Identity**: the tuple (USER, HOST, PORT, jump hops) of R9, compared exactly.
- **Canonical name**: a remote name printed by R10; stored names are always canonical.
- **Shown name**: a remote name as shown to the owner (R11).
- **Transport**: the ssh process of a connection and the mux over its standard streams.
- **Relay**: `edom-ptyd --mux` on the host. **Agent**: the relay's `files` and `exec`
  services (R31).
- **Files channel**, **exec channel**, **ptyd channel**: a mux channel opened for that
  service.
- **Remote buffer**: a buffer whose visit names a remote file.
- **Owner's connect**: a connection attempt started by a command the owner ran (a key, a
  click, `M-x`, a prompt's action) at depth 0, as `spec/security/principals.md` counts
  depth. **Background connect**: any other attempt (session restore, reconnect after a
  drop, a watch, a package's or timer's request).
- **Stamp**, **content hash**, **visited stamp**, **seen stamp**, **racy**: as in
  `spec/core/files.md` §2, with the host's clock (R76).
- Sizes in **bytes** unless said; names and paths on the wire are bytes; times are the
  editor's monotonic clock unless said; modification times are nanoseconds since
  1970-01-01 UTC by the host's clock.

## 3. Interface

### 3.1 Commands

| Command | Effect | Keys by default | Contract |
|---|---|---|---|
| `find-file` (and every command that reads a file name) | external | as now | Takes remote names (R1 to R8); visits as R61. |
| `dired` | external | as now | Lists a remote directory (R83). |
| `tramp-cleanup-connection` | external | none | Read a connection (`Cleanup connection: `, the connected and lost hosts by shown prefix, require-match) and clean it up (R27). |
| `tramp-cleanup-this-connection` | external | none | Clean up the connection of the current buffer's default directory; `Not a remote buffer` otherwise. |
| `tramp-cleanup-all-connections` | external | none | Clean up every connection. |
| `list-remote-connections` | local | none | Show `*remote connections*` (read-only): per connection its shown prefix, state (R24), mux and file service versions, buffers, programs and terminals on it. |

### 3.2 Settings

| Setting | Type | Default | Who may set | Meaning |
|---|---|---|---|---|
| `tramp-default-method` | string | `"ssh"` | owner | The method of a `-` hop (R2). |
| `tramp-default-user` | string or `nil` | `nil` | owner | The user of a hop without one, before `ssh -G` (R9). |
| `remote-file-name-inhibit-cache` | integer seconds, `t` or `nil` | 10 | owner | How long a cached stat is used (R77): `t` never, `nil` until invalidated. |
| `auto-revert-remote-files` | boolean | `#t` | owner | Remote buffers are watched (R79). |
| `tramp-connection-timeout` | integer seconds | 60 | owner | The longest a connection attempt may take, not counting time a question of R16 is open (R14). |
| `tramp-use-ssh-controlmaster-options` | boolean | `#f` | owner | When `#t`, edom adds `-o ControlMaster=auto -o ControlPath=DIR/%C -o ControlPersist=no` (DIR a private directory of edom's). |
| `tramp-remote-path` | list of strings and symbols | `(tramp-default-remote-path)` | owner | `PATH` of programs on a host (R93). |

The remote command and ssh program are the terminals' ([terminals](terminals.md#R98)).
Settings that name programs or paths stay the owner's whoever sets them.

### 3.3 Hooks

- `tramp-cleanup-connection-hook`: runs after a connection is cleaned up (R27), with one
  argument, the connection's canonical prefix (`/ssh:USER@HOST[#PORT]:`); current buffer
  unchanged.

### 3.4 Lisp

- `(file-remote-p FILE &optional IDENTIFICATION CONNECTED)` as in Emacs: `nil` for a local
  name; else the canonical prefix, or with IDENTIFICATION `method`, `user`, `host`,
  `localname` or `hop` that part (a string, `nil` when absent); with CONNECTED non-`nil`,
  `nil` unless the connection is `ready`. It MUST NOT connect.
- `(file-local-name FILE)`: the local name of a remote FILE, FILE itself if local.
- `default-directory` of a remote buffer is a remote name ending in `/`.
- The control Lisp's `start-process` with a remote `#:directory` runs on that host (R88).
- elisp-lite: `file-remote-p` and `file-local-name` as above; its process functions stay
  unsupported (`spec/lisp/elisp-lite.md`).

### 3.5 Rust API (`edom_core::remote`, re-exported by `edom_api`)

- `FileName` (`Local(PathBuf)` or `Remote(RemoteName)`), `FileName::parse(&str)`,
  `FileName::local() -> Option<&Path>`, `Display` printing the canonical name.
- `RemoteName { hops: Vec<Hop>, local: PathBuf }`, `Hop { method, user, host, port }`,
  `RemoteName::prefix()`, `RemoteName::identity()`.
- `Ed::buffer_file(id) -> Option<&Path>`: `None` for a remote buffer (R12).
  `Ed::buffer_file_name(id) -> Option<&FileName>`, `Ed::default_directory(id) -> FileName`.
- `ConnectionState` (R24), `Editor::remote_connections()`, `Editor::remote_poll()` (shared
  with terminals).
- The process choke point takes a remote directory in `ProcessCommand::dir` (R87).
- File operations on a host for packages, each answered on the editor's thread by a
  callback and never waited for (R196 to R200): `Ed::remote_file_kind(name, connect, then)`,
  `Ed::remote_read_small(name, max, connect, then)`, `Ed::remote_write_new_file(dir,
  prefix, suffix, bytes, then)`, `Ed::remote_write_file(name, bytes, then)`,
  `Ed::remote_remove_file(name, then)`; `Ed::visit_file_name_at_line(name, line)` (R201).
  Package API 26.

### 3.6 `edom-ptyd`

- `edom-ptyd --mux`: mux version 2 with services (R31).
- `edom-askpass PROMPT`: ssh's askpass helper, a small binary beside edom's executable
  in the bundle (R17).

## 4. Behaviour

### 4.1 File names

- **R1** A string is a remote name when it starts with `/`, does not start with `/:`, and
  its text up to the first `/` after the first character contains a `:` that ends a hop
  of R2. Such a string MUST be parsed as `/HOP(|HOP)*:LOCALNAME` and is never a local
  path anywhere in edom. A string that is not a remote name is local.
- **R2** A hop MUST be `METHOD:[USER@]HOST[#PORT]` where METHOD is `-` (meaning
  `tramp-default-method`) or 1 to 32 ASCII letters, digits and `-`; USER 1 to 64 ASCII
  letters, digits and `._-`, not starting with `-`; HOST 1 to 253 ASCII letters, digits and
  `.-_`, not starting with `-`, or `[` an IPv6 address `]`; PORT 1 to 65535 in decimal
  without leading zeros. METHOD `ssh`, `scp`, `sftp`, `rsync` and `sshx` MUST all mean ssh;
  any other is refused with `file-error` `Method M is not supported`.
- **R3** A name with more than `HOPS_MAX` = 4 hops, an empty host (`/ssh::/x`), or a hop
  that does not match R2 MUST be refused with `file-error` `Not a remote file name: NAME
  (a local name that looks so is written /:NAME)`, NAME shown cleaned (R117).
- **R4** The local name MUST be: an empty one or `~` the remote home; `~/REST` REST under
  the remote home; else an absolute path, normalized lexically as local paths are
  ([files](../core/files.md#R1)). A relative local name other than these MUST be refused
  (R3's error). `~USER` is not supported (R3's error).
- **R5** At a file prompt (`expand_path`), whatever precedes the last `//` or the last
  `/~/` of the typed text MUST be dropped as for a local name, host and all, before R1 is
  applied to the rest. A relative name typed in a remote default directory MUST be on that
  host, under that directory.
- **R6** A name starting with `/:` MUST be local: the path is the rest, starting with its
  `/`. `/:` quotes; it is not part of the file's path.
- **R7** Every hop but the last MUST be a jump host (R13); the agent is used only on the
  last.
- **R8** A remote name MUST be parsed where it enters edom (a prompt, the session, the
  recent files, the trust and grants files, a package's or Lisp's string) into a `FileName`,
  and passed as one inside edom; edom MUST NOT join a remote name's text to a local path or
  take its text as a local path.
- **R9** A hop's identity MUST be (USER, HOST, PORT): USER the hop's, else
  `tramp-default-user`, else the `user` that `/usr/bin/ssh -G [-l USER] [-p PORT] -- HOST`
  prints; PORT the hop's, else `ssh -G`'s `port`; HOST as written, ASCII letters folded to
  lower case. A connection's identity is the last hop's identity and the jump hops'
  identities in order. `ssh -G` MUST run off the editor's thread, through the choke point
  as `Core("remote")`, its output read up to 1 MiB, once per hop text per run; when it
  fails the hop's own USER (or the local user name) and 22 are used.
- **R10** The canonical name MUST be `/` then each hop as `ssh:USER@HOST` with `#PORT` when
  PORT is not 22, joined by `|`, then `:`, then the absolute local name (the home resolved
  by the agent, R46; until it is known, `~` is kept as written and the name is not yet
  canonical, so it is not stored, R109).
- **R11** A shown name MUST leave out the USER that `ssh -G` would choose and a PORT of 22,
  abbreviate the remote home as `~`, and show the method as written by the owner where it
  was (the canonical method otherwise).
- **R12** `Ed::buffer_file` and every API that returns a local `Path` MUST return `None`
  (or refuse) for a remote buffer; only APIs that return `FileName` see remote names. A
  package not taught about hosts then treats a remote buffer as a buffer without a file.

### 4.2 The connection

- **R13** A connection MUST run `SSH -T -e none -o ConnectTimeout=10 -o
  ServerAliveInterval=15 -o ServerAliveCountMax=3 [-o BatchMode=yes] [-J JUMPS] [-l USER]
  [-p PORT] -- HOST 'REMOTE-COMMAND --mux'`, SSH and REMOTE-COMMAND as for terminals, JUMPS
  the jump hops as `USER@HOST[:PORT]` joined by `,`, each HOST checked by R2 and the
  terminals' `valid_host`, through the process choke point as `Core("remote")`, with no
  shell, in the home directory, its environment the editor's with `SSH_ASKPASS`,
  `SSH_ASKPASS_REQUIRE` and `EDOM_ASKPASS_*` set by R16 and nothing else added.
- **R14** A connect MUST fail with `HOST is unreachable: took longer than N s` when the
  preamble has not come `tramp-connection-timeout` seconds after ssh started, not counting
  the time a question of R16 was open.
- **R15** A background connect MUST pass `-o BatchMode=yes` (ssh asks nothing and fails).
  An owner's connect MUST NOT pass it, and MUST give ssh the askpass helper of R16.
- **R16** For an owner's connect, ssh MUST get `SSH_ASKPASS` = the path of `edom-askpass`
  beside edom's executable, `SSH_ASKPASS_REQUIRE=force`, `EDOM_ASKPASS_SOCKET` = a Unix
  socket in a fresh private directory (mode 0700) bound 0600 for this attempt only, and
  `EDOM_ASKPASS_TOKEN` = 32 random bytes in hex. The socket MUST accept only peers of the
  editor's uid that send that token first, at most `ASKPASS_MAX` = 8 questions per attempt,
  each prompt at most 4096 bytes; it MUST be removed when the attempt ends.
- **R17** `edom-askpass PROMPT` MUST connect to `EDOM_ASKPASS_SOCKET` (checked as a
  socket of its own uid in a private directory), send the token, the prompt and
  `SSH_ASKPASS_PROMPT`, print the answer and a newline on standard output and exit 0; on
  a refusal or an empty answer to a confirmation it MUST exit 1 with nothing printed.
- **R18** Each question MUST be an owner-only prompt (`spec/security/principals.md`),
  opened only when no prompt is open and no key sequence is half typed, after the question
  delay: `HOST asks: TEXT` with TEXT the prompt cleaned (R117) and cut to 500 characters;
  when `SSH_ASKPASS_PROMPT` is `confirm` (a host key or a key's confirmation) with
  candidates `no` (first) and `yes`, answered as typed; otherwise as a secret
  (`Prompt::secret`: shown as bullets, kept in no history, read by no query). `C-g` MUST
  answer nothing (ssh then fails). An answer MUST go only to the helper that asked.
- **R19** edom MUST store no password, passphrase, one-time code or private key, in memory
  past the answer's write to the helper or on disk.
- **R20** One connection per identity MUST carry every remote file, program and terminal of
  that host: terminals open ptyd channels on it. While a connection is `connecting`,
  requests MUST wait for it, not start another.
- **R21** Requests on a connection that is `failed` MUST fail at once with its reason for
  `RETRY_FLOOR` = 1 s after the failure; after that, or at once for an owner's command, a
  new attempt MUST be made.
- **R22** A connection that is `lost` MUST NOT be reconnected by itself, except that its
  remote terminals reconnect as [terminals](terminals.md#R103) says (a background
  connect). The next request on it MUST start a new attempt (owner's or background as
  R15).
- **R23** After a reconnect, the connection MUST set every watch again (R79), look at
  every remote buffer of that host as the watcher would (R80), and settle every
  `save-unconfirmed` buffer (R68).
- **R24** A connection's state MUST be one of: `idle` (none yet, or cleaned up);
  `connecting` (ssh started, waiting for the preamble; `asking` while a question of R18 is
  open); `ready (MUX, FILES)` with the versions agreed; `no-agent (WHY)` (the preamble
  never came, or the relay speaks mux 1, or the file service refused every version: ptyd
  channels may still work, files and programs fail with WHY); `lost (WHY)` (the transport
  ended after `ready`); `failed (WHY, AT)` (an attempt failed). Transitions: `idle` →
  `connecting`; `connecting` → `ready`, `no-agent`, `failed`; `ready` → `lost`, `idle`;
  `no-agent` → `lost`, `idle`; `lost`, `failed` → `connecting`, `idle`.
- **R25** When the transport ends, every channel MUST end with the reason (the last line
  of ssh's standard error appended when there is one, cleaned as R117), every request in
  flight MUST fail with `HOST: the connection was lost (WHY)`, and every program on it
  MUST be reported exited with no code and the note `the connection to HOST was lost`.
- **R26** A connection that carries no remote buffer, program, watch, terminal or request
  for `IDLE_CLOSE` = 10 minutes MUST be closed (ssh's input ended, killed after the
  terminals' `SSH_GRACE`) and become `idle`.
- **R27** Cleaning up a connection MUST end its transport as R26 does (programs on it are
  ended by the host when the relay's input ends, R51), drop its stat cache, watches and
  `ssh -G` answers, make it `idle`, leave its buffers (they reconnect when next used), say
  `Cleaned up HOST`, and run `tramp-cleanup-connection-hook`. A connection carrying a
  modified remote buffer whose save is unconfirmed MUST first ask `HOST has a save not
  confirmed (NAME); clean up anyway? (yes or no) `.

### 4.3 The mux, version 2, and the agent's versions

- **R28** The relay MUST write the preamble `edom-ptyd mux 2\n`. The editor MUST accept
  `edom-ptyd mux 1\n` and `edom-ptyd mux 2\n` (after skipping noise as
  [terminals](terminals.md#R94) does) and treat any other `edom-ptyd mux N\n` as `no-agent
  (HOST's edom-ptyd speaks mux N; this edom speaks 1 and 2)`.
- **R29** In mux 2, an OPEN's payload MUST be a service name: empty or `ptyd` (a daemon
  connection, as in mux 1), `files` or `exec`. A relay MUST close a channel of another name
  with the reason `unknown service NAME`. Over mux 1 the editor MUST open only ptyd
  channels and MUST put a connection whose file service is asked for in `no-agent (HOST's
  edom-ptyd is too old for files: it speaks mux 1)`.
- **R30** Frames, kinds, windows, credit and channel numbering MUST be as in mux 1
  ([terminals R92](terminals.md#R92), [R93](terminals.md#R93), [R95](terminals.md#R95)); the
  relay MUST still refuse an OPEN from the editor's side only, and the editor MUST end the
  stream on an OPEN from the relay.
- **R31** The relay MUST serve `files` and `exec` channels itself, as the user it runs as,
  with no token; ptyd channels go to the daemon as in mux 1.
- **R32** On a files channel the first frame MUST be the editor's `Hello` (R34) and the
  agent MUST answer within `HELLO_TIMEOUT` = 5 s with `Welcome` or `Refused`. The editor
  MUST speak the highest version in both ranges; when there is none it MUST make the
  connection `no-agent (HOST's agent speaks files A to B; this edom speaks C to D)`.
- **R33** A later version of the file service MUST only add requests and answers; a
  request or answer of version 1 MUST keep its meaning in every later version.

### 4.4 The files wire

- **R34** A files or exec frame MUST be a wire frame as the daemon's (u32 big-endian length
  L, 1 ≤ L ≤ `FILES_FRAME_LIMIT` = 1 MiB, then L bytes: a u8 tag and the body), with numbers
  little-endian, byte strings as a u32 length and the bytes, lists as a u32 count and the
  items, the count refused when it cannot fit in the bytes left. Paths and names are byte
  strings. A frame that breaks this, an unknown tag, or a body longer or shorter than its
  message MUST end the channel (`the agent on HOST sent a broken frame`).
- **R35** Editor to agent, each request after `Hello` carrying a u32 request id first:
  `Hello` 1 (magic `EDFS`, u16 lowest, u16 highest version), `Stat` 2 (path, u8 follow
  links), `Realpath` 3 (path), `List` 4 (path, u32 at most, u8 with metadata), `Read` 5
  (path, u64 at most), `WriteBegin` 6 (path, u8 mode: 0 the target's, 1 private 0600, 2 the
  given; u32 mode; u8 precondition: 0 none, 1 a stamp (i64 mtime ns, u64 length, u8 has
  hash, u64 hash), 2 must not exist), `WriteChunk` 7 (bytes), `WriteCommit` 8 (u64 length,
  u64 hash), `WriteAbort` 9, `Mkdir` 10 (path, u8 parents, u32 mode), `Remove` 11 (path, u8
  recursive), `Rename` 12 (from, to, u8 replace), `Copy` 13 (from, to, u8 replace, u8
  recursive), `Chmod` 14 (path, u32 mode), `Watch` 15 (path), `Unwatch` 16 (watch id),
  `ProjectRoot` 17 (path, list of marker names), `Which` 18 (program, PATH), `Hash` 19
  (path, u64 at most), `Cancel` 20 (the id to cancel).
- **R36** Agent to editor, each carrying the request id it answers (a watch event its
  watch id): `Welcome` 64 (u16 version, agent version string, os, arch, home path, u32 uid,
  i64 host time ns), `Refused` 65 (message), `Fail` 66 (u8 kind: 1 not found, 2 permission
  denied, 3 is a directory, 4 not a directory, 5 exists, 6 too large, 7 not a file, 8
  changed (precondition), 9 cancelled, 10 other; message), `Done` 67, `Stat` 68 (u8 kind: 1
  file, 2 directory, 3 link, 4 other; u64 length, u32 mode, u64 links, u32 uid, u32 gid, i64
  mtime ns, i64 host time ns, link target or empty), `Path` 69 (u8 found, path), `Entries`
  70 (u8 more, list of (name, u8 kind, u8 is link, and with metadata: u64 length, u32 mode,
  u64 links, owner name, group name, i64 mtime ns)), `Opened` 71 (a `Stat` body), `Chunk` 72
  (bytes), `End` 73 (u64 length, u64 hash), `Ready` 74, `Written` 75 (a `Stat` body),
  `Event` 76 (u8: 1 changed, 2 removed, 3 overflow), `Hashed` 77 (u64 length, u64 hash, a
  `Stat` body).
- **R37** A path the editor sends MUST be absolute, valid UTF-8, without NUL, without `.` or
  `..` components, and at most `PATH_MAX_BYTES` = 4096 bytes. The agent MUST refuse any
  other with `Fail` 10 `not an absolute path` and act on nothing.
- **R38** Answers to different requests MAY interleave; the frames of one answer (`Entries`
  with `more`, `Opened` then `Chunk`s then `End`) MUST come in order. `Chunk` and
  `WriteChunk` bodies MUST be at most `CHUNK_MAX` = 256 KiB. At most `REQUESTS_MAX` = 64
  requests MAY be in flight on a channel; the agent MUST answer one more with `Fail` 10
  `too many requests`.
- **R39** `Read` MUST send `Opened` with the file's metadata, then its bytes in chunks,
  then `End` with the length and content hash (`spec/core/files.md` §2) of what it sent;
  it MUST refuse (without sending bytes) a directory (3), something not a regular file (7,
  without blocking on a FIFO), and a file longer than its limit (6), and MUST stop with
  `Fail` 6 if more than the limit came while reading.
- **R40** A write is one request: `WriteChunk`, `WriteCommit` and `WriteAbort` carry the
  id of its `WriteBegin`, whose answers are `Ready` and then `Written` or `Fail`; a
  `WriteAbort` is answered `Done`, as a `Cancel` is under its own id. `WriteBegin` MUST
  create `.NAME.edom-PID-N.tmp` beside the target (links in the
  target resolved, as [files](../core/files.md#R13)) exclusively with the mode asked, and
  answer `Ready`; `WriteChunk`s are appended; `WriteCommit` MUST check the length and hash
  against what came (`Fail` 10 `the bytes did not arrive whole` otherwise), sync the
  temporary file, check the precondition against the target as it is then (`Fail` 8 when it
  does not hold), rename it over the target, sync the directory (a failed directory sync is
  not an error), and answer `Written` with the new metadata. Any failure, a `WriteAbort`, or
  the channel's end before `Written` MUST remove the temporary file and leave the target as
  it was.
- **R41** `Remove` with recursive MUST NOT follow symbolic links: a link is removed, not
  what it points to. `Copy` recursive MUST copy links as links. `Rename` without replace
  MUST fail 5 when the target exists.
- **R42** `List` MUST send at most its limit of entries, never `.` or `..`, in the
  directory's order, in `Entries` frames each within the frame limit; the last frame's
  `more` is 0. When the directory holds more, every frame's `more` MUST be 1 and the answer
  MUST end with `Fail` 6 `more than N entries` (D2).
- **R43** `Watch` MUST answer `Done` and then send `Event` 1 when the file's content or
  metadata changes, 2 when it is removed or renamed away, at most once per watch per
  100 ms (later changes coalesced into the next event), and `Event` 3 when it cannot keep
  watching (the editor then polls, R80). An agent without a kernel watch facility MUST poll
  the file's stat at most once a second itself. At most `WATCHES_MAX` = 4096 watches per
  connection; one more MUST be `Fail` 6.
- **R44** `ProjectRoot` MUST answer the nearest directory at or above the path (the path
  itself when it is a directory, else its parent) holding an entry named by one of at most
  16 markers, each 1 to 64 bytes without `/`, or `Path` with found 0 at the root.
- **R45** `Which` MUST answer the program's path found as the host's `execvp` would with the
  given `PATH` (relative entries skipped), or `Path` found 0.
- **R46** `Welcome`'s home path MUST be what the agent's `$HOME` is (else the password
  database's); the editor MUST use it for `~` (R4) and refuse a home that is not an
  absolute path of at most 4096 bytes (`no-agent (HOST's agent has no home)`).
- **R47** `Cancel` MUST make the agent stop the request as soon as it can and answer it
  `Fail` 9 (a `Read` stops sending chunks; a write is aborted as by `WriteAbort`).

### 4.5 The exec service

- **R48** An exec channel's first frame MUST be `Spawn` 32: program, list of arguments,
  directory, list of (name, value) to set, list of names to unset, u8 pty (0 none; 1 and
  u16 cols, u16 rows), u8 stdin (0 `/dev/null`, 1 a pipe); the agent MUST answer `Started`
  80 (u32 pid) or `Fail` and close the channel.
- **R49** The agent MUST start the program with the agent's own environment, then the
  unset names removed, then the set pairs (a later pair wins; an unset wins over a set of
  the same name, as [processes](processes.md#R1)), in the directory, as the leader of a
  new session (a pty's slave as its controlling terminal when asked), looking the program up
  on the environment's `PATH` with relative entries skipped. A directory that does not
  exist MUST fail 1 without starting anything.
- **R50** Then: editor to agent `Stdin` 33 (bytes), `CloseStdin` 34, `Signal` 35 (u8 as the
  daemon's: 1 interrupt, 2 terminate, 3 hangup, 4 kill; sent to the process group), `Resize`
  36 (u16 cols, u16 rows); agent to editor `Stdout` 81 (bytes), `Stderr` 82 (bytes),
  `StdinStopped` 84 (no body; once, R191), `Exit` 83 (u8 0 no code, 1 and an i32 code, 2 and
  a u8 signal), after which the channel closes.
  Output MUST be sent in the order read per stream, in bodies of at most `CHUNK_MAX`.
- **R51** The editor closing an exec channel, or the transport ending, MUST make the agent
  send `SIGHUP` and, 2 s later if it is still running, `SIGKILL` to the program's process
  group.
- **R52** At most `EXEC_MAX` = 64 exec channels MAY be open on a connection; the editor
  MUST refuse one more with `process-error` `HOST runs 64 programs for edom already`.

### 4.6 Visiting and reading

- **R53** Visiting a remote name MUST make or find the buffer on the editor's thread without
  waiting: a buffer already visiting the same canonical name (or, once resolved, the same
  resolved name, R56) MUST be returned, as [files](../core/files.md#R2); otherwise a new
  buffer named by R58, holding no text, read-only, in state `reading` (R71), with its visit
  recorded, MUST be made current at once, and the read requested.
- **R54** The read MUST be a `Read` with the visit size limit
  ([files](../core/files.md#R4)); its answer MUST be checked and decoded exactly as a local
  file's ([files R4](../core/files.md#R4), [R5](../core/files.md#R5)): a directory opens a
  remote dired buffer in the buffer's place, a file too large, not regular or not UTF-8 MUST
  fail with the local messages (P shown by R11) and remove the buffer. A file that does not
  exist MUST make the buffer an empty new file (`(New file)`), `on_disk` false.
- **R55** When the bytes come, the buffer MUST be filled as a local load is (not a
  transaction; unmodified; stamp from `Opened` and `End`; modes from the local name; the
  packages told; the undo history read, R75), become writable, and its windows' points stay
  at 1 unless set meanwhile. Bytes MUST be taken only up to the `End`; an `End` whose length
  or hash differs from what came MUST fail the read (`the file on HOST changed while it was
  read`; read again once).
- **R56** After the read, the buffer's resolved name MUST be the `Realpath` of the local
  name on the same host; another remote buffer with that resolved name makes this visit
  return that buffer (the new one removed) as [files](../core/files.md#R2) says.
- **R57** A read that fails for the connection (R25, `no-agent`, `failed`, timeout) MUST
  leave the buffer, holding no text and read-only, in state `unreachable (WHY)`; its text
  reads `HOST is unreachable: WHY` as a placeholder that is not the buffer's content (not
  saved, not in undo); `revert-buffer` in it MUST try again (an owner's connect).
- **R58** A remote buffer MUST be named by its local name's last component cleaned (R117);
  when names collide, [files R8](../core/files.md#R8) applies with the canonical prefix
  counted as one leading directory shown `HOST:`, so the same path on two hosts is
  `main.rs<devbox:>` and `main.rs<build:>`.
- **R59** `default_directory` of a remote buffer MUST be the remote directory of its file
  (or the directory a remote dired buffer shows), as a remote name; [files
  R9](../core/files.md#R9) otherwise.
- **R60** `read_file` of a remote name (Lisp's, a package's) MUST run off the editor's
  thread and answer through a callback, never block.

### 4.7 Saving

- **R61** Saving a remote buffer MUST do [files R14](../core/files.md#R14),
  [R15](../core/files.md#R15) and [R17](../core/files.md#R17) from the stamp it has (no
  request on the editor's thread), then hand the rope, canonical name, line ending and
  content state to the connection's save queue and say `Saving file P...`. Saves of one
  connection MUST be written in the order handed over.
- **R62** Before a remote save is sent, its text MUST be written to the buffer's local
  auto-save file (R72) by the auto-save writer, and the save MUST wait for that write; a
  failure of that write MUST NOT stop the save (it is said, R72).
- **R63** The save MUST be `WriteBegin` (mode: the target's; precondition: the visited
  stamp, or "must not exist" for a file not on disk), the text in UTF-8 with the visit's
  line ending as `WriteChunk`s, then `WriteCommit` with its length and hash.
- **R64** On `Written`: when the buffer still visits that name, its saved state MUST become
  the content state handed over, its stamp the answer's (with the written hash), its
  auto-save files removed, `Wrote P: L lines, B bytes` said, its undo history written when
  its content state is still the one written, and the packages' after-save work run, as
  [files](../core/files.md#R19).
- **R65** On `Fail` 8 (changed): [files R16](../core/files.md#R16)'s question MUST be asked
  (`NAME has changed since visited or saved. Save anyway? (yes or no) `); `yes` MUST send
  the save again without precondition; any other answer MUST leave the buffer modified and
  say `Not saved`.
- **R66** On any other `Fail` before `WriteCommit` was sent, or a connection that fails
  before then: the buffer MUST stay modified and `Saving P failed: WHY` be said; the host's
  file is as it was.
- **R67** When the connection is lost after `WriteCommit` was sent and before its answer,
  the buffer MUST stay modified and enter `save-unconfirmed` (R71); the mode line shows
  `save unconfirmed` (face `mode-line-warning`); `Saving P to HOST was not confirmed: the
  connection was lost; edom will check when it reconnects` MUST be said.
- **R68** A `save-unconfirmed` buffer MUST, on reconnect, send `Hash` of its file: when the
  length and hash are those of the text sent, it MUST be marked saved as R64 (stamp from
  the answer) and `Saving P to HOST was confirmed` said; otherwise it MUST become `loaded`,
  still modified, its disk state `Changed`, and `The save of P to HOST did not happen; it is
  still modified` said. Until then the buffer MUST NOT be marked saved, and a new save of it
  MUST first settle it so, then be sent with the stamp that settling gave as its
  precondition.
- **R69** A save handed over while the connection is not `ready` MUST wait for a connection
  (an owner's connect for `save-buffer`, R15) for at most `tramp-connection-timeout`, then
  fail as R66.
- **R70** Writes on the editor's thread that local saving makes (`save_buffer` on the
  caller's thread, the restart's save-all) MUST NOT be done for remote buffers on the
  editor's thread: they hand over as R61, and the quit's and restart's question
  ([files](../core/files.md#R28)) MUST wait at most 5 s for remote saves in flight, then
  count each that did not finish as lost: `NAME's save to HOST is not confirmed (its text is
  in the auto-save file)`.
- **R71** A remote buffer's state MUST be one of: `not-read` (restored, R107), `reading`,
  `unreachable (WHY)`, `loaded` (with its disk state `InStep`, `Changed` or `Deleted`, as a
  local buffer), `saving` (a save handed over and not answered; the buffer stays editable),
  `save-unconfirmed`. Transitions: `not-read` → `reading`; `reading` → `loaded`,
  `unreachable`, removed (R54); `unreachable` → `reading`; `loaded` → `saving` → `loaded`
  or `save-unconfirmed`; `save-unconfirmed` → `loaded` (R68) or `saving`. Text can be
  edited only in `loaded`, `saving` and `save-unconfirmed`.

### 4.8 Auto-save, recovery, undo histories

- **R72** A remote buffer MUST be auto-saved as a local one is ([files
  R44](../core/files.md#R44), [R45](../core/files.md#R45)), here, in `DATA/auto-save/#FLAT#`
  with FLAT made from its canonical name by [files R45](../core/files.md#R45)'s escaping
  (each `/` made `!`, `!`, `%`, control characters and bytes not UTF-8 written `%XX`), so no
  remote name can name a local file outside that directory. A secret file's rule ([files
  R45](../core/files.md#R45)) applies by canonical name.
- **R73** `auto_save_check` MUST list a remote auto-save file as recoverable without
  connecting (the host's file time is not known at start), and say it apart: `Auto-save data
  of P on HOST is kept: M-x recover-file brings it back`.
- **R74** `recover_file` of a remote name MUST visit it as R53 and, once read, replace its
  text with the auto-save file's as [files](../core/files.md#R48); when the host is
  unreachable it MUST open a buffer holding the auto-saved text that visits the remote name,
  modified, `on_disk` unknown, so that saving it once connected writes it (with R65's
  question if the file changed).
- **R75** A remote file's undo history MUST be kept here as a local file's
  (`spec/core/transactions.md`), keyed by the canonical name, and read only after the
  buffer's text came (R55).

### 4.9 Auto-revert and caches

- **R76** A remote file's stamp MUST be taken from the agent's metadata and hash; racy
  (`spec/core/files.md` §2) MUST be judged by the host's time in the same answer.
- **R77** A connection MUST keep a stat cache: a path's last `Stat` or `List` metadata and
  when it came, used for `remote-file-name-inhibit-cache` seconds (never with `t`;
  until invalidated with `nil`). A save, rename, copy, removal, mkdir or chmod edom makes
  MUST invalidate the paths it touches and their directories; a watch `Event` its file;
  `revert-buffer`, `dired`'s refresh and cleanup the whole cache of the directory or
  connection. A visit, a save's precondition and a revert MUST NOT use the cache.
- **R78** The cache MUST hold at most `STAT_CACHE_MAX` = 100,000 entries per connection,
  forgetting the oldest first.
- **R79** With `auto-revert-remote-files` on and a remote buffer watched by [files
  R33](../core/files.md#R33), its file MUST be watched by a `Watch`; dropped when the buffer
  stops being watched.
- **R80** An `Event` 1, an `Event` 3 (then every `auto-revert-interval`, at least 5 s), a
  reconnect (R23) or a focus-in MUST make edom `Stat` the file and, when the stat differs
  from the seen stamp or the stamp is racy, `Read` it, and apply what it finds as [files
  R34](../core/files.md#R34) to [R42](../core/files.md#R42) (`Quiet`, `Changed`, `Gone`), on
  the editor's thread in its poll. `Event` 2 MUST be followed by a `Stat` before the buffer
  is said `Deleted`.
- **R81** Findings MUST be dropped as [files](../core/files.md#R42) says, and while the
  buffer is `saving` or `save-unconfirmed`.
- **R82** A remote dired buffer that is watched MUST watch its directory and list again on
  its events.

### 4.10 Directories, completion, recent files, projects

- **R83** A remote dired buffer MUST list with `List` (with metadata, at most
  `DIRED_MAX_ENTRIES`), show owner and group names as sent (cleaned, R117, at most 32
  characters) and otherwise format as a local one; it MUST appear at once with a header line
  and `listing HOST...` and fill when the entries come. File operations MUST be the agent's
  requests (`Copy`, `Rename`, `Remove`, `Mkdir`, `Chmod`) with dired's questions unchanged;
  a copy or move between two connections, or between here and a host, MUST stream through
  edom (`Read` and `WriteBegin`, or the local file access), off the editor's thread, saying
  its progress at most once a second, a move removing the source only after the copy was
  `Written`.
- **R84** File-name completion in a remote directory MUST list it with `List` (without
  metadata, at most 10,000 entries) off the editor's thread, show its candidates when they
  come (the prompt shows `listing HOST...` until then), and use the stat cache for the
  directory's listing within R77's time.
- **R85** Completion of a hop's host MUST offer the hosts of the terminals' host history and
  of `~/.ssh/config` as [terminals](terminals.md#R100) reads them, off the editor's
  thread, and the methods `ssh` and `-` after `/`.
- **R86** Recent files MUST keep remote buffers' canonical names (at most `RECENT_FILES_MAX`
  in all) and show them by R11; choosing one visits it (R53). A project root on a host
  MUST be found by `ProjectRoot` with the markers local project detection uses, off the
  editor's thread, and kept as a remote name for the run; until it is known, the project
  is the file's directory.

### 4.11 Programs on a host

- **R87** A `ProcessCommand` whose `dir` is a remote name MUST be started on that host
  through an exec channel. The choke point MUST check it exactly as a local start
  ([broker](../security/broker.md#R11): the code hold, `runs_code_from` the remote directory
  trusted by R111, the principal's grant, the on-behalf principal, the host's policy),
  with the program as named, before anything is sent.
- **R88** The environment sent MUST be the remote project environment of the directory
  (R103) then the command's own `env` and `unset`; the editor's own environment MUST NOT be
  sent, and neither MUST any variable that edom adds to local children (the editor server's,
  the terminal's, `GIT_TERMINAL_PROMPT=0` excepted: it MUST be set unless the command names
  it).
- **R89** A remote command whose program is a path MUST name a path on the host; one that is
  a name MUST be looked up on the host (R45, R49). `installed` of a remote command MUST be
  `Which` with the remote `PATH`, off the editor's thread, cached for the connection.
- **R90** A read-only remote child MUST get `/dev/null` as standard input, its standard
  error kept to `STDERR_LIMIT` as [processes](processes.md#R4); a piped one pipes; one on a
  pty MUST be a pty on the host. Output reaches the caller as a local child's does, through
  the same sinks, bounded as they are (`PROCESS_OUTPUT_HELD`).
- **R91** A remote start MUST NOT wait on the editor's thread for the connection: `spawn_as`
  already runs off it; `spawn_piped` from the editor's thread MUST return a child whose
  streams fill once the channel is open and whose exit is reported if it cannot start.
- **R92** Paths a remote program prints MUST be taken as paths on its host: a feature that
  turns a printed path into a file name (vc, the pickers, `wgrep`, a language server) MUST
  join a relative one to the remote directory it ran in and make an absolute one a remote
  name on the same identity; it MUST NOT make a local name of one.
- **R93** A remote program's `PATH` MUST be: for each item of `tramp-remote-path`, a string
  an absolute directory, `tramp-default-remote-path` the agent's `PATH`,
  `tramp-own-remote-path` what the host's login shell gives (`$SHELL -lc 'printf %s
  "$PATH"'` run once per connection through the exec service, at most 64 KiB), joined in
  order, relative entries and duplicates dropped; a project environment's `PATH` comes after
  as [broker](../security/broker.md#R13).
- **R94** `vc`, `magit` and `majutsu` MUST find a remote repository with `ProjectRoot`
  (`.git`, `.jj`) and run git and jj on its host in it as R87, with the same arguments and
  variables as locally; their buffers' paths are remote names (R92); the branch segment
  of a remote buffer comes from the host as R203 says, and what they read or write as
  files in the repository goes through the files service as R202 says.
- **R95** The pickers' file list and search in a remote project MUST run `rg` on the host
  (R87) with the same arguments; a host where `Which` finds no `rg` MUST say `rg is not
  installed on HOST` and list nothing.
- **R96** evil's `:!CMD` and `terminal-run` in a buffer whose default directory is remote
  MUST run on that host, the trust check made on the remote directory.
- **R97** `helia` MUST refuse a remote root (`helia works on notes on this machine`);
  `jinx`, the minibuffer and other features that act on a buffer's text MUST work on a
  remote buffer's text here, starting nothing on the host.
- **R98** `agda` MUST run the host's `agda` (R87) for a remote file, its paths translated as
  R92.

### 4.12 Language servers, envrc, terminals

- **R99** A language server for a remote buffer MUST run on its host (R87) in the remote
  root, piped; edom MUST send the host's paths as `file://` URIs (`rootUri`, documents,
  edits) built from local names, and MUST make every `file:` URI the server sends a remote
  name on the same identity (R92). A URI with a host part, or a scheme other than `file:`,
  MUST NOT be opened.
- **R100** One server MUST serve buffers of one connection only; a remote buffer MUST NOT be
  sent to a local server or to a server of another host.
- **R101** `installed` checks of servers for a remote root MUST be `Which` on the host
  (R89).
- **R102** The text of remote buffers MUST go to a host only as R63 (saving it there), R99
  (its own host's servers) or a program's standard input the owner's command gave it.
- **R103** `envrc` MUST run the host's `direnv` (R87) for a remote `.envrc` in a trusted
  remote directory, and its environment MUST apply only to remote children on that
  identity under that directory, never to a local child or another host's.
- **R104** A remote untrusted `.envrc` MUST give no environment, as
  [grants-trust](../security/grants-trust.md#R29).
- **R105** A remote buffer's mode line MUST show `@HOST` (HOST shown by R11) and its state
  while it is not `loaded` in step (`reading`, `unreachable`, `saving`, `save unconfirmed`).
- **R106** A terminal opened in a buffer whose default directory is remote MUST be a remote
  terminal on that connection (ptyd channel) whose session is created with that local
  directory; an OSC 7 directory reported in a remote terminal MUST be a remote name on that
  identity, never local; an OSC 8 `file:` link from it MUST open on that host.

### 4.13 The session

- **R107** A remote buffer MUST be saved in the session as `(buffer (name STRING) (file
  CANONICAL) (point INT) ...)` like a local one, and restored as `not-read` (R71): named,
  holding no text, without connecting. It MUST be read (R54, a background connect) when one
  of its windows is first shown, and be kept in the session as it was until then.
- **R108** A `not-read` or `unreachable` buffer MUST keep the saved point and window points
  to apply after the read.
- **R109** A name that is not yet canonical (R10) MUST NOT be stored in the session, the
  recent files, the trust file or the grants file; the buffer stores it once canonical.
- **R110** A remote buffer whose host was unreachable at restore MUST stay in the session
  (as a local file on a volume not mounted, [session](../core/session.md#R8)).

### 4.14 Trust and grants

- **R111** A trusted root MAY be a remote name (canonical, with its resolved local name by
  `Realpath` on the host). It MUST cover only remote names of the same identity at or below
  its local name, by components; a remote root MUST NOT cover a local path or another
  identity's, and a local root MUST NOT cover a remote name.
- **R112** `trusted_or_ask(dir)` for a remote `dir` MUST NOT wait: until `dir`'s resolved
  name is known, it MUST return false and queue its question (asked once it is known, as
  [grants-trust](../security/grants-trust.md#R23)); the question MUST show the shown name
  (`/ssh:devbox:~/repo is not trusted: ...`).
- **R113** Remote roots MUST be written to the trust file by their canonical name, one per
  line, as local roots are; a line that parses as a remote name is a remote root, and one
  that starts with `/` and fails R1 to R4 MUST be skipped.
- **R114** What a host sends (file contents, names, resolved paths, `ProjectRoot`
  answers, OSC 7, language-server URIs, program output) MUST NOT make any directory
  trusted, a grant given, or a question about either answered.
- **R115** A guarded package MAY open, read, list or write a remote file only with a `file`
  grant of its own whose target is a remote directory (canonical) covering the file by R111;
  a local `file` grant MUST NOT cover it. The owner's question for one MUST name the host
  (`P wants to read /ssh:devbox:~/x: allow it for /ssh:devbox:~/?`). A guarded package's
  program with a remote directory MUST need both its process grant and that file grant.
- **R116** Remote control's `open` of a remote name MUST be refused (`HOST is not
  connected`) unless its connection is `ready`; it MUST never make a connection.

### 4.15 What a host can send

- **R117** Every name, path, owner, group, message, prompt and reason a host sends MUST be
  shown as `shown_name` cleans a name (SEC-0101: no format characters, control characters
  as spaces) and cut to 200 characters (500 for R18's prompts), wherever it is shown:
  buffer names, dired lines, completion candidates, the mode line, the echo area,
  `*remote connections*`. The exact bytes are kept for requests.
- **R118** An `Entries` name that is empty, `.`, `..`, holds `/` or NUL, or is longer than
  `NAME_MAX_BYTES` = 1024 bytes MUST be dropped; one that is not UTF-8 MUST be dropped and
  counted, the listing saying `N names that are not UTF-8 are not shown`.
- **R119** A `Path` answer (`Realpath`, `ProjectRoot`, `Which`), a home, a link target and a
  watch event MUST be taken only as a path on the same identity; an answer that is not an
  absolute path within `PATH_MAX_BYTES` MUST fail the request. A `ProjectRoot` answer that
  is not at or above the path asked MUST be ignored (no project).
- **R120** An answer to a request id not in flight, a second answer, an `Event` for a watch
  not set, or a frame of a kind the editor does not expect on that channel MUST end the
  channel and fail what is in flight on it (`the agent on HOST answered out of turn`).
- **R121** A `Read` MUST take at most its limit of bytes whatever the `Opened` said; a
  `List` at most its limit of entries whatever `more` says; output of a remote program at
  most what its sink holds; more MUST be refused as R39, R42 say or dropped as the sink
  drops.
- **R122** A message from a host MUST NOT cause a local file to be written other than the
  auto-save file and undo history of a remote buffer (named by edom from the canonical name,
  R72, R75) and a file the owner's own command copies from the host (R83); it MUST NOT cause
  a local program to start, a local file to be read or sent, or the editor's environment to
  be sent.
- **R123** The relay MUST NOT open channels (R30); what comes on a connection MUST NOT open
  a buffer, a prompt or a window except as the answer to a request edom made (ssh's
  questions of R18 answer the connect).

### 4.16 The editor's thread

- **R124** What talks to a host, or runs `ssh -G`, MUST NOT run on the editor's thread:
  connecting, every request, every save, every program start, and reading `~/.ssh/config`
  for completion run on threads whose answers the editor takes in its poll.
- **R125** A command that needs an answer from a host (visiting, listing, `revert-buffer`,
  `magit-status`) MUST return at once, its result shown when it comes; a later command in
  the same buffer that the answer would change MUST see the state of R71 (refused with
  `NAME is being read from HOST` while `reading`, or `NAME: HOST is unreachable: WHY`).

### 4.17 Hardening, third pass (2026-11-22)

- **R126** *A host's names on a Mac's disk.* A host's file system usually tells `X` from
  `x` and NFC `é` from NFD `é`; the Mac's data volume (APFS, case- and
  normalization-insensitive by default) does not. Every local file named from a remote
  canonical name (R72's auto-save file, R75's undo history, a cache) MUST therefore be
  named so that two canonical names that differ in any byte never name one local file:
  FLAT MUST also escape every upper-case ASCII letter (`%41`) and every byte outside
  ASCII, or the hashed form (`#H#`, with the canonical name on its first line) MUST be
  used for every remote name; and the first line MUST be compared byte for byte with the
  buffer's canonical name before the file is listed (R73), recovered (R74), read or
  removed. Otherwise `/ssh:h:/src/Makefile` and `/ssh:h:/src/makefile`, open at once,
  auto-save into one file, and recovering one brings back the other's text.
- **R127** *Remote names are compared as the host does.* Whether two remote names are one
  file (the same buffer, R111's cover, R115's grants, the visited list) MUST be decided on
  the canonical names after `Realpath` on the host (byte for byte), never by the local
  file system's rules or a local `Path` made from the text; a host whose own volume folds
  case (a Mac) gives one name per file through its `Realpath`.
- **R128** *A held buffer is held on the host too.* A remote buffer made by remote
  control's `open`, an edit request or a forwarded launch
  ([remote-control](remote-control.md#R121)) MUST start nothing on its host (no language
  server, R99; no `direnv`, R103; no version control program, no `find-file-hook`) until
  the owner acts in it, as a local held buffer does (remote-control R98 to R100); the
  connection it needed is the only thing made (R116 says it is not made either unless
  `ready`).
- **R129** *A trusted host is the machine it was.* A remote trusted root (R111) MUST
  record, beside its canonical name, the host's key as ssh verified it (the fingerprint
  the agent's preamble reports, or `ssh-keygen -F` over the known hosts file) and the
  `hostname` that `ssh -G` resolved for the alias; when either differs at a later
  connection the root MUST cover nothing and the owner be asked again (R112's question,
  saying `HOST is another machine than the one you trusted`). An alias in
  `~/.ssh/config` pointed at another machine must not carry the trust with it.
- **R130** *Two clocks.* A host's file times come from the host's clock. They MUST be
  compared only with earlier times of the same file from the same host (auto-revert,
  R80; the save's change test, R65), never with the local clock or a local file's time;
  in particular no question about recovery MUST depend on whether the local auto-save file
  is newer than the remote file. Times shown (dired, `*remote connections*`) MUST be the
  host's UTC seconds shown in the local zone.
- **R131** *Bounds on connections.* At most 32 connections MUST be open at once (each is
  an ssh process with three pipes, its askpass socket while connecting, and its threads);
  a request needing a 33rd MUST fail with `file-error` `Too many hosts are connected
  (M-x tramp-cleanup-connection)` and make nothing, and a guarded package's requests MUST
  NOT open more than 4 of them. Each counts against
  [processes](processes.md#R79)'s reserve of descriptors.
- **R132** *An agent from another release.* The relay and agent on a host may be older or
  newer than edom (a host updated apart from the Mac, or two Macs sharing a home). The
  versions of R28 and R32 MUST decide everything a request means; edom MUST NOT install or
  replace a host's `edom-ptyd` by itself, and MUST say once per connection which version
  it speaks with (`HOST's agent speaks files N`).

### 4.18 Hardening, fifth pass (2026-11-22): the wire, the agent, the shared connection

- **R133** *A newer relay serves an older edom.* A relay MUST NOT write a preamble that an
  editor speaking fewer mux versions cannot read: `edom-ptyd --mux` with nothing else MUST
  write `edom-ptyd mux 1\n` (what every edom reads), and MUST write `edom-ptyd mux 2\n` only
  when the command line says the editor reads it (`--mux=2`, the highest version the editor
  speaks). The editor MUST send `--mux=2`; when the relay is too old to know the flag (its
  usage on standard error and no preamble) it MUST try once more with `--mux` and take mux 1
  (no files, R29). R132's "older or newer" holds only with this: a host whose `edom-ptyd`
  is updated (a shared home, a second Mac) must not lose the older edom its terminals.
  (D11.)
- **R134** *Answers that cross a request.* R120 ends the channel on an answer out of turn,
  but some answers cross the editor's own requests in flight and are in turn: an `Event`
  for a watch whose `Watch` was sent and not yet answered, or whose `Unwatch` was sent and
  not yet answered `Done`, MUST be ignored (not taken as out of turn), and the agent MUST
  send no `Event` for a watch before the `Done` that sets it. A watch MUST be forgotten by
  the editor when its `Unwatch` is answered, not when it is sent. (D12.)
- **R135** *A files channel is not the connection.* When the files channel ends and the
  mux is still alive (the agent broke the protocol, answered out of turn, or its thread
  died), the connection MUST stay `ready` for its terminals; the next file request MUST open
  a new files channel on the same mux (with a new `Hello`), and nothing but the transport's
  own end (R25) or a cleanup (R27) MUST close the mux. Requests in flight on the old channel
  fail with its reason; its watches are set again on the new one (R23's steps, without a
  reconnect). (D13.)
- **R136** *Watch events are bounded at the editor too.* The editor MUST NOT trust R43's
  rate: per watch at most one look (R80) MUST be in flight, events arriving meanwhile
  coalesced into one more look after it; events beyond 10 per second per connection MUST
  be dropped and the watch treated as overflowed (`Event` 3, the buffer polled); what a
  connection's threads hand the editor MUST be bounded (at most 1024 waiting items per
  connection, the rest coalesced or dropped with a note), and no event MUST start a thread
  of its own. A host that sends events without end must cost the editor one look per
  buffer per poll interval, not a thread per event. (D14.)
- **R137** *A request given up is let go.* A request whose answer (or the next frame of
  it) has not come in `ANSWER_TIMEOUT` = 120 s MUST be removed from the requests in flight,
  free its slot of R38, and be cancelled (R47); its late frames are then ignored as
  answers to a cancelled request, not out of turn. Waiting for a slot MUST be bounded by
  the same timeout, failing with `HOST: no answer in 120 s`. A host that stops answering
  some requests (a hung network file system there) must not, after 64 of them, hang every
  later request to that host. (D15.)
- **R138** *Every answer ends.* An answer of many frames MUST end within bounds whatever
  the host sends: a `Chunk` of 0 bytes, or an `Entries` frame with no entries and `more` 1,
  MUST be taken as a broken frame (R34); a listing MUST be given up (cancelled, R47, and
  answered with what came, as cut short) once its limit of entries has come, without
  waiting for the host's last frame; and the whole of one answer MUST come within 10
  minutes. (D16.)
- **R139** *Hashing is bounded.* `Hash` MUST be asked with the visit size limit
  ([files](../core/files.md#R4)), never without one; a file longer than its limit MUST be
  answered `Fail` 6, and the settling of R68 then counts as not confirmed. The agent MUST
  hash a file as it reads it, in bounded memory, and MUST NOT hold more than one
  `CHUNK_MAX` of a file at a time to answer `Read` or `Hash`. A file grown on the host
  while a save was unconfirmed must not make the relay (and every terminal it carries)
  run out of memory. (D17.)
- **R140** *A save keeps the file the file.* R40's rename over the target makes a new
  file: on the host it MUST NOT silently change what the owner would notice. So
  `WriteBegin` with mode 0 MUST give the temporary file the target's group (when the
  agent's user may) as well as its mode; a target with more than one hard link, or owned by
  another user than the agent's, MUST be answered `Fail` 2 `NAME has other links: a save
  would separate them` or `NAME belongs to USER: a save would make it yours` (shown as
  the save's failure), until an in-place write is specified; and a symbolic link whose
  target does not exist MUST be written at the path the link names (resolved by
  `readlink` against its directory), never replaced by a regular file. (D18.)
- **R141** *Opening a channel stalls no other.* The relay MUST take each OPEN off the
  thread that reads the editor's frames: connecting to the daemon (or starting it,
  [terminals R91](terminals.md#R91)) for a new terminal MUST NOT stop the frames of the
  files channel or of other terminals, which go on being read and credited meanwhile.
  (D19.)
- **R142** *ssh's questions belong to their attempt.* When an attempt ends (ready, failed,
  timed out, cleaned up), every question of R18 it asked that is still waiting MUST be
  dropped, and one that is open MUST be closed with `HOST: the connection attempt ended`;
  nothing typed after it ends MUST be taken as an answer. A late `HOST asks: password`
  for an ssh that has gone must not be left for the owner to type a secret into. (D20.)
- **R143** *Which of ssh's questions is which.* ssh sets `SSH_ASKPASS_PROMPT=confirm`
  only for a key's confirmation; its host-key question ("Are you sure you want to continue
  connecting (yes/no/[fingerprint])?") comes with no hint, and `none` marks a notice (a
  security key waiting for a touch) that ssh ends itself. So: a prompt with no hint that
  ends in `(yes/no/[fingerprint])?` MUST be asked shown as typed (not as a secret), with
  candidates `no` and `yes`; a `none` MUST be shown in the echo area (`HOST: TEXT`) and
  answered at once with nothing, never as a question. (D21; the hint values are as this
  pass reads OpenSSH's `readpass.c`, and are to be checked against the ssh edom runs.)
- **R144** *Temporary names are unique per relay.* The temporary file of R40 MUST be named
  uniquely across every files channel of one relay process (the counter shared by the
  process, or the channel's number in the name), so that two channels saving one file at
  once (a files channel opened again, R135) fail by R40's precondition, not by a name
  collision. (D22.)

### 4.19 Hardening, fifth pass (2026-11-22): visiting, saving, names and commands in remote buffers

- **R160** *An owner's connect gives up.* An owner's request on a connection that fails
  (R21's "at once for an owner's command") MUST make exactly one new attempt; when that
  attempt fails the request MUST fail with its reason. No request MUST start more than one
  attempt by itself, and a stuck save MUST end as R69 says. Otherwise a host that is down,
  or a password the owner refuses with `C-g`, starts ssh again and again for as long as
  edom runs, asking the same question each time, and repeated failed logins can lock the
  owner's account or get his address banned by the host.
- **R161** *Text from a program never names a host.* A path that a local program reports
  (a local terminal's OSC 7 directory, a language server's `file:` URI, a line of a
  program's output turned into a file name) MUST be a local path even when its text looks
  remote (R1): edom MUST NOT parse it as a remote name, and wherever such a local path is
  shown or put into a prompt as text (a file prompt's initial input, `:pwd`, a picker) it
  MUST be written quoted, `/:PATH` (R6). A local terminal's OSC 7 report whose path looks
  remote MUST be ignored. Only the owner's own typing, a remote buffer's own directory
  (R59), a remote terminal's report (R106), the session, the recent files and the trust
  and grants files may name a host.
- **R162** *A host's secrets are secrets here too.* The secret rule of R72 (no auto-save
  file, no undo history: [files R45](../core/files.md#R45), `spec/core/transactions.md`)
  MUST be applied to a remote file with the host's home (`Welcome`'s, R46) as the home:
  `/ssh:h:~/.aws/credentials`, `~/.kube/config`, `~/.ssh/config` and the other places
  under a home MUST be kept nowhere here, as the same files on the Mac are not.
- **R163** *Nothing done on the wrong machine.* Until programs on hosts (R87 to R104) are
  built, every feature that runs a program or names a file relative to a buffer's
  directory MUST, in a remote buffer (a remote file, a remote directory, a remote
  terminal), refuse with `file-error` `NAME is on HOST: COMMAND works on this machine's
  files (programs on hosts come in a later edom)` instead of using a directory here:
  evil's `:!`, `:r`, `:e NAME`, `:w NAME`, `:cd`, `:pwd`'s answer, `terminal`,
  `terminal-run`, the pickers' files and search, `project-root`, the Lisp file prompts,
  `C-x 5 f`, and the current file's rename, copy and delete with a typed name. Each MUST
  never fall back to the editor's working directory or the home here.
- **R164** *A remote buffer is saved by every save command.* `save-buffer`, evil's `:w`,
  `:wq`, `:x`, `:up` and `:wa`, `save-some-buffers`, `save-buffers-restart-edom` and the
  degraded mode's `s` ([app](../shell/app.md#R99)) MUST save a modified remote buffer (hand
  it over, R61) or count it as not saved; none MUST say `No file name` of it, skip it, or
  restart with it unsaved. A restart or quit after such a save MUST wait for its answer as
  R70 says, and count one that did not come as not saved.
- **R165** *A remote buffer keeps one file.* Writing a remote buffer to another name
  (`write-file`, `:w NAME`) MUST make it visit only the new name: a local name makes it a
  local buffer that is no longer remote (its remote visit, watch and auto-save state
  dropped), or the write MUST be refused (D4). A buffer MUST never be both a local visit
  and a remote one.
- **R166** *Recovery reads what was kept.* `recover-file` (and `recover-this-file`) of a
  remote name MUST read the auto-save file R72 and R126 name, compare its first line with
  the canonical name byte for byte, and put its text into the remote buffer as R74 says.
  `auto_save_check`'s message of R73 MUST NOT be said until that works.
- **R167** *An answer of a request that is over is dropped.* Every answer a thread hands
  back for a remote buffer (a read, a look, a settling, a save) MUST carry the request's
  token and be dropped unless it is still the buffer's latest of its kind; in particular a
  settling started before a later save was handed over MUST NOT settle that later save,
  and a look started while a save was in flight MUST NOT be applied after the save's
  answer. A look's text MUST be applied only when its stamp is not older than the
  buffer's stamp (the same host's clock, R130).
- **R168** *A save not confirmed stays so until it is settled.* A save of a
  `save-unconfirmed` buffer that fails before it could settle (the connection fails, the
  `Hash` fails) MUST leave the buffer `save-unconfirmed` with the same sent length and hash,
  not `loaded`. When settling finds that the earlier save did not happen, the new save
  MUST then be sent as R68 says, with the visited stamp as its precondition.
- **R169** *A files channel's end is not the connection's (as R135, from the core's side).* When the files channel ends
  and the transport lives (R120's out-of-turn answer, a broken frame, the agent's file
  service ending), the connection MUST stay `ready` for its terminals; the next file request
  MUST open a new files channel (at most one a second) and MUST NOT end the ssh that carries
  live terminal channels. Only the transport's end makes a connection `lost`.
- **R170** *A name with a user is not canonical until ssh is asked.* A typed name that
  gives every hop's user but leaves out a port names ssh's port for it (R9), not 22; it
  MUST NOT be taken as canonical, given an identity, compared for trust or grants (R111,
  R115), or stored (R109) until `ssh -G` has said the port. Only a name read back from the
  session, recent files, trust or grants files (written canonical, R10) means port 22 by
  leaving it out.
- **R171** *The Lisp's names are the core's.* `file-remote-p` and `file-local-name` in the
  control Lisp and elisp-lite MUST take as remote exactly the names R1 to R4 take, and
  refuse (answer `nil` for) what R2 and R3 refuse: a user or host starting with `-`, a port
  above 65535 or with a leading zero, a relative local name.
- **R172** *elisp-lite's file functions never take a remote name as a path.* An
  elisp-lite file primitive (`insert-file-contents`, `write-region`, `file-exists-p`,
  `make-directory`, ...) given a name that is remote by R1 MUST signal `file-error` `NAME is
  on another machine` (or go through the core, later), and MUST NOT give its text to the
  local file system.

### 4.20 Programs on hosts, phase 2 (2026-11-22)

- **R173** *The agent's own environment.* Version 2 of the file service MUST add, and only
  add (R33), the request `Getenv` 21 (u32 id, name) answered `Value` 78 (u32 id, u8 set,
  bytes value): the value of that variable in the environment the agent's programs start
  in (R49), `set` 0 when it is not set. The editor MUST ask it only of an agent that agreed
  version 2, and MUST take what it answers only as text for R93 (`PATH`, `SHELL`), never
  as a path here. With an agent of version 1, `tramp-default-remote-path` stands for a
  `PATH` the editor does not know: the program is then sent no `PATH` and gets the agent's.
- **R174** *A remote directory is never a directory here.* A `ProcessCommand` whose `dir`'s
  text is a remote name MUST start only through the remote runner (R87), and MUST be
  refused by every local runner and by the terminal daemon here (`would run on another
  machine`), whoever hands it to them; its `runs_code_from` MUST name a directory on the
  same identity (a local one, or one on another host, is refused), and the trust of the
  one never stands for the other's. A program on a host is started from no local
  directory, project environment or `PATH`.
- **R175** *A program printed it on its machine.* A path from a program's output that a
  feature turns into a file name (git's `--absolute-git-dir`, rg's files) MUST be made a
  file name of the machine the program ran on by one function (`printed_path`): for a
  program on a host, a relative path under the directory it ran in and an absolute one on
  the same identity (R92); for a program here, a local path, and nothing for one whose text
  is a remote name (R161).

### 4.21 Hardening, sixth pass (2026-11-23): programs on hosts

- **R176** *Every program on a host passes the choke point.* A program started on a host by
  any path (an exec channel, or a session created in the host's terminal daemon to run a
  command line, as `terminal-run` and `terminal` in a remote directory do) MUST be checked as
  R87 says before anything is sent: the code hold, `runs_code_from` the remote directory on
  the same identity, the principal (`Core("terminal")` for a terminal), the on-behalf
  principal (remote control's process grant) and the policy. A caller's own
  `trusted_or_ask` is not enough. (D54.)
- **R177** *A terminal on a host stays on the host.* A directory a remote terminal's program
  reports (OSC 7) MUST be taken as a remote name on the terminal's identity, the reported
  path joined onto the terminal's hops; a report naming another host, or one that does not
  parse, MUST be ignored. A remote terminal's directory MUST never become a path here, and
  a terminal whose program lives in a host's daemon MUST count as a remote buffer for R96
  and R163 whatever it last reported, terminals opened by host name (`~`) included: one
  starts in the host's home as a remote name. (D53.)
- **R178** *A request the editor stops reading is given up.* Every request the editor stops
  reading (a `Read` cancelled past its limit, an answer timeout, a watch whose `Done` or
  `Unwatch` came late) MUST be given up: removed from those in flight, its slot freed, and
  its late frames ignored for as long as its channel lives. The set of ids given up MUST NOT
  be emptied while one of them can still be answered; when it is full, the channel MAY be
  closed and opened again (R135) instead. (D55.)
- **R179** *A program on a host ends with its link.* When the transport ends, the relay
  MUST NOT exit until every exec channel's program has been sent `SIGHUP` and, after
  `HANGUP_GRACE`, `SIGKILL` to its group, or has ended. The programs run in sessions of
  their own (R49), so no hangup from sshd reaches them: the relay's signals are the only
  thing that ends them. The same holds when edom quits and for `tramp-cleanup-connection`.
  (D56.)
- **R180** *A stop is never queued behind input.* An exec channel's `Signal` frames and its
  close MUST reach the program however much input waits for it: the agent MUST read the
  channel's frames on a thread that never waits on the program's standard input, and the
  editor's kill MUST be sent even while its writer waits on the mux window. Input the
  program has not taken MAY be dropped once the channel closes. (D57.)
- **R181** *A host's printed paths stay on that host.* Every feature that turns a host
  program's output into a file name (the pickers' files and matches and their
  `find-file-other-window` text, embark's targets, wgrep's exports, vc) MUST do it through
  `printed_path` (R175). A printed absolute path whose text is a remote name MUST become a
  local path on the same identity (`/ssh:me@h:/ssh:x@y:/z`), never a name of another host;
  `Path::join` of printed text onto a root's text MUST NOT be used for this. (D58.)
- **R182** *The login shell's `PATH` is bounded.* R93's `$SHELL -lc` MUST end within the
  connect timeout; on overrun it is killed and the item gives no `PATH`. At most one search
  for a connection's `PATH` MAY run at a time, the others waiting for its answer, and its
  answer is kept for the connection. (D59.)
- **R183** *Starting slots are per host.* The bound on programs being started MUST be
  counted per connection: a host that never answers MUST NOT stop programs starting on
  another. `installed`'s background `Which` MUST NOT take a slot a program's start needs.
  (D60.)
- **R184** *Cleanup says what it stops.* `tramp-cleanup-connection` of a connection that
  runs programs for edom (exec channels, terminals created by `terminal-run`) MUST ask
  first, as R27 asks for an unconfirmed save: `HOST runs N programs for edom (git, make,
  ...); end them? (yes or no) `; `tramp-cleanup-all-connections` MUST ask once for all.
  (D61.)
- **R185** *A remote directory is a name, not text.* A `ProcessCommand` MUST run on a host
  only when its directory comes from a name R161 lets name a host (the owner's typing, a
  remote buffer's directory, a remote root, a remote terminal's directory by R177). Text
  from a local program or a package service that looks remote MUST NOT connect anywhere;
  the choke point MUST refuse a remote `dir` whose identity has no connection and that the
  owner did not name in this run, rather than connect in batch mode (D43). (D62.)
- **R186** *Trust of a remote root is checked on the host.* `runs_code_from` a remote
  directory MUST be checked against the trusted roots by its resolved name (`Realpath` on
  the host, R111), not by its text: a link under a trusted root that points outside it MUST
  NOT carry the trust, and `..` MUST be resolved by the host. Until that is built, the trust
  question MUST name the directory as the host resolves it. (D63.)
- **R187** *Every dropped watch event is looked at.* When R136 drops events past 10 a second
  on a connection, every watch whose event was dropped MUST be treated as overflowed: its
  buffers looked at once the second ends, then every `auto-revert-interval` as R80 says for
  `Event` 3. (D65.)
- **R188** *Watches come back without a request.* When the files channel ends on a live
  transport (R135), the editor MUST open a new one and set its watches again within R169's
  one second, whether or not a file request comes. (D66.)
- **R189** *An old relay is asked again only when the login worked.* R133's second try with
  a bare `--mux` MUST be made only when the first ssh logged in and its relay said nothing
  of a version; it MUST NOT run ssh again when ssh or the login failed or the host has no
  `edom-ptyd`. Each extra ssh is one more failed login (R160) and, with a password, one
  more question. (D67.)
- **R190** *A local path shown is quoted.* `abbreviate_path` and every other place that
  shows a local path MUST write one whose text looks remote as `/:PATH` (R6, R161), never
  as a remote name. (D68.)

- **R191** *Input past the bound is said, never truncated quietly.* While an exec
  channel lives, its program's standard input MUST NOT lose bytes the agent accepted: when
  R180's queue for a program that does not read passes its bound, the agent MUST either
  stop reading that channel's `Stdin` frames (the mux window holding the editor back) while
  it still reads `Signal` and close, or close the input and tell the editor, whose
  `process-send` then fails with `PROGRAM on HOST stopped taking its input` and every later
  one with it. A program MUST NOT see the end of its input after a prefix of what was sent
  as though that were all. (D69.)
- **R192** *A terminal's code is trusted where the host resolves it.* R186 holds for a
  terminal started in a host's daemon with a command line (`terminal-run`, and `terminal`
  where it runs one) as for an exec channel: the directory it runs code from MUST be
  resolved on the host and the resolved name trusted before the session is created, and
  the session started in the resolved directory. A code directory written from the home
  (`/ssh:me@h:~/x`, a terminal opened by host name) MUST be resolved the same way, never
  passed on with its text trusted alone; one the host cannot resolve MUST be refused.
  (D70.)
- **R193** *Cleanup's question counts what cleanup ends.* R184's count and names MUST be
  of programs that cleaning up ends. A `terminal-run` session living in the host's terminal
  daemon, which outlives the relay, MUST either be ended by the cleanup (its session
  killed, as R184 says) or be left out of the question and named after it as still
  running (`devbox: 1 terminal goes on (make)`). (D71.)
- **R194** *A terminal's own host is matched by name, not by a first label.* R177's test
  that an OSC 7 report names the terminal's own host MUST compare a DNS name's first label
  only with a DNS name's, and an address (IPv4, IPv6) only whole: `10.0.0.6` is not
  `10.0.0.5`'s. (D72.)
- **R195** *Dropped watch events are looked at within two seconds.* R187's look at
  watches whose events were dropped MUST happen within two seconds of the drop however
  many events go on arriving: a second that begins before the look MUST NOT put it off.
  (D73.)

### 4.22 Version control's files on a host (2026-11-24)

What the porcelains read and write as files in a repository, which phase 2 left on this
machine (D44), goes to the host through the files service. Each operation runs on a thread
of its own and answers on the editor's thread (R124); a package never sees the files
channel.

- **R196** *What a name is.* `remote_file_kind` MUST answer what a remote name is on its
  host without following a link (`File`, `Dir`, or `Other` for a link and anything else),
  `None` when nothing is there. With `connect` false it MUST use only a connection that is
  up and fail otherwise: what edom looks at by itself never connects (R27).
- **R197** *Small reads.* `remote_read_small` MUST answer the file's bytes, at most `max`
  (R121; past it `TooLarge`), `None` when there is no such file, any other failure as an
  error naming the file. `connect` is as R196's.
- **R198** *A new file of its own.* `remote_write_new_file` MUST write the bytes to a new
  file in the directory named `PREFIX-STAMP-N.SUFFIX` (a stamp of the time and a counter of
  the editor's) with mode 0600, whole or not at all (R40), and MUST NOT replace or write
  through anything already at that name: the agent's create-only commit (`Absent`) takes the
  name with a hard link from the temporary file, which fails if any file or link is there,
  and only a file system without hard links falls back to the look-then-rename of R40. A
  taken name is retried with another, at most 16 times.
- **R199** *Atomic writes, never through a link.* `remote_write_file` MUST replace the file
  as R40 does (a temporary file beside it renamed over it, its mode kept) and MUST refuse a
  link at the name (`NAME is a link; not written`): a repository's files may lead anywhere.
- **R200** *Removal.* `remote_remove_file` MUST remove a link, never what it leads to (R41);
  nothing there is not an error. A removal asked while the link is down connects again
  (R160) so that a file written for a program does not stay behind.
- **R201** *A visit at a line.* `visit_file_name_at_line` of a remote name MUST put point at
  the start of that line (1-based; past the last line, the last) once the text has come, or
  at once when it is here; a later visit at another line before the text comes wins. `RET`
  on a diff's line in a repository on a host (vc R71's visit) MUST use it.
- **R202** *The porcelains' files on a host.* In a repository on a host:
  - magit's hunk and line staging, unstaging, discarding, reversing and applying (status
    and diff buffers) MUST write the patch with R198 in the repository's git directory on
    the host (`EDOM_HUNK-PID-STAMP-N.patch`), run `git apply ARGS PATH` there with the
    patch's path on the host only once it is written, and remove it with R200 when the job
    answers, whatever it says. A write that fails runs nothing; `git apply` refusing the
    patch leaves the index as it was (git's own lock); a link that drops while it runs ends
    it there (R51) before it changes the index, and the patch is still removed.
  - The interactive rebase's list MUST be written with R199 (`EDOM_REBASE_TODO` in the git
    directory, or a running rebase's `rebase-merge/git-rebase-todo`), the list's buffer
    closed and `git rebase -i` started (its sequence editor `cp -- PATH` with the path on
    the host) only once it is written; a failed write leaves the list open as the owner
    wrote it. `r e` MUST read the running list with R197 (1 MiB, vc R34). The list's buffer
    keeps magit.md's owner-only edits.
  - After each read of a status, magit MUST look at the git directory on the host (R196,
    never connecting) for `rebase-merge`, `rebase-apply`, `MERGE_HEAD`, `CHERRY_PICK_HEAD`
    and `REVERT_HEAD`, and for a rebase read the rest of its list (R197); when that differs
    from what the status showed, it reads the status again. Its menus' rebase, merge,
    cherry-pick and revert suffixes then appear as they do here.
  - majutsu's ignore MUST read the workspace's `.gitignore` with R197 (an unreadable one is
    not taken for an empty one) and write it with R199.
- **R203** *The branch of a file on a host.* The mode line's version control segment of a
  buffer visiting a file on a host MUST show its repository's branch, bookmark or change id
  as for a local one, the repository being the root R86 found (`.jj` or `.git`). It MUST
  be found off the editor's thread, only in a repository the owner trusts (nobody asked),
  never for a buffer remote control holds (remote-control R99), and never by connecting: a
  `.jj` directory there (R196) makes it jj's, found by `jj log` run there (R87); else git's
  `HEAD` is read there (R197), through a `.git` file's `gitdir:` for a worktree. A host
  that cannot be asked shows no branch until the next look (a save, a version control
  command, a trust).

### 4.23 Hardening, eighth pass (2026-11-24)

- **R204** *A stop of a program's input is said when it comes.* When the agent says a
  program's input took no more (`StdinStopped`, R191), the editor MUST say so at once, in
  the echo area and in the process's buffer when it has one (`PROGRAM on HOST stopped
  taking its input: N bytes sent after that were not given to it`), whether or not
  anything is sent after it; `process-send-eof` (closing the input) after a stop MUST fail
  as R191's sends do. R191's close-and-tell branch otherwise says nothing in the common
  case: one `process-send-region` larger than what the program has read, then the end of
  input, where no later send meets the stop and the program acts on a prefix of the
  region as though it were all.
- **R205** *A link planted after the look is not written through.* R199's refusal MUST
  hold when the write commits, not only when it is asked: the agent MUST take the target
  without following a link at its last name (`WriteMode`s that resolve a link, R40's
  write-through for a visited file, MUST NOT be used by `remote_write_file`), so that a
  link put at the name between the look and the write is replaced by the rename, as
  `write_in_repo` does here (vc R51), never written through.
- **R206** *Only a file system without hard links falls back.* R198's look-then-rename
  MUST be used only when the hard link fails because the file system has none
  (`EPERM`/`ENOTSUP`/`EOPNOTSUPP` from `link`, `EXDEV` cannot happen beside the target);
  any other failure (`ENOSPC`, `EMLINK`, `EIO`, `EACCES`) MUST fail the write, the
  temporary file removed.

### 4.24 Hardening, ninth pass (2026-11-24)

- **R207** *An owner's connect is the owner's own key.* R15's "owner's connect" MUST be
  one made as the direct effect of a key the owner typed (or of a keyboard macro he
  plays). Keys that remote control's `keys` request types, or that another principal
  feeds, MUST make a background connect (`BatchMode`, no askpass), whatever command they
  reach ([remote-control](remote-control.md#R123)); with no way to tell, the connect is a
  background one.

## 5. State and persistence

In memory: per connection, its identity, state (R24), ssh process, mux, channels, versions,
the agent's `Welcome`, the stat cache (R77), the watches, the `ssh -G` answers, the
`Which` answers, the remote `PATH`, the save queue; per remote buffer, its canonical and
resolved names, state (R71), stamp, and the content state of a save in flight.

On disk (here):

- Auto-save files of remote buffers: `DATA/auto-save/#FLAT#` (R72), mode 0600, as local
  ones.
- Undo histories of remote files, keyed by canonical name (R75).
- The session file's buffer entries (R107) and its `(remote-hosts STRING*)` (terminals),
  which hosts reached by files join.
- Recent files (R86) and the trust and grants files (R113, R115), with canonical names.
- The askpass socket, only while an attempt asks (R16), in a fresh private directory.

On a host: nothing but the files edom writes there and, between `WriteBegin` and its end, the
temporary file of R40.

Grammar of a stored remote name:

```text
remote-name ::= "/" hop ( "|" hop )* ":" "/" path
hop         ::= "ssh:" user "@" host [ "#" port ]      ; canonical: method ssh, user given
```

Unreadable or odd files: a stored name that does not parse (R1 to R4) is dropped from the
session (`NAME was not restored: not a remote file name`), the recent files and the grants
file, and skipped in the trust file (R113); one that parses but is not canonical is taken
and stored canonical next time.

Crash points:

- edom ends while a save is in flight: the host's file is the old or the new one (R40); a
  temporary file is left only if the agent was killed too; the text is in the auto-save
  file (R62), recovered by R73 and R74.
- The link drops before `WriteCommit`: the host's file is the old one; after: R67 and R68.
- The agent ends during a `Read`: the read fails (R57); nothing is written here.

## 6. Errors

| Kind / where | Message | When |
|---|---|---|
| `file-error` | `Not a remote file name: NAME (a local name that looks so is written /:NAME)` | R3, R4 |
| `file-error` | `Method M is not supported` | R2 |
| `file-error` | `HOST is unreachable: WHY` | R14, R21, R57 |
| `file-error` | `HOST has no edom agent (edom-ptyd): WHY` | `no-agent` (R24, R28, R29, R32) |
| `file-error` | `HOST's edom-ptyd speaks mux N; this edom speaks 1 and 2` | R28 |
| `file-error` | `HOST's edom-ptyd is too old for files: it speaks mux 1` | R29 |
| `file-error` | `HOST's agent speaks files A to B; this edom speaks C to D` | R32 |
| `file-error` | `HOST: the connection was lost (WHY)` | R25 |
| `file-error` | `the agent on HOST sent a broken frame`, `the agent on HOST answered out of turn` | R34, R120 |
| `file-error` | the local messages of [files](../core/files.md#R4) with P a shown name | R54 |
| `file-error` | `the file on HOST changed while it was read` | R55 |
| `file-error` | `NAME is being read from HOST` | R125 |
| `file-error` | `Permission denied: P`, `No such file or directory: P`, ... (the agent's kinds) | `Fail` |
| message | `Saving P failed: WHY`, `Not saved` | R65, R66 |
| message | `Saving P to HOST was not confirmed: ...`, `Saving P to HOST was confirmed`, `The save of P to HOST did not happen; it is still modified` | R67, R68 |
| message | `Cleaned up HOST`; `Not a remote buffer` | R27 |
| message | `Cleaned up HOST; N terminal(s) go(es) on there (PROGRAMS)` | R193 |
| `process-failed` | `PROGRAM on HOST stopped taking its input` | R191 |
| `process-error` | `DIR cannot be resolved on HOST (WHY): code is not run from a directory whose trust cannot be checked` | R192 |
| terminal | `[Not started: WHY]` and `NAME: not started: WHY` | R192 |
| message | `N names that are not UTF-8 are not shown` | R118 |
| prompt | `HOST asks: TEXT` | R18 |
| prompt | `HOST has a save not confirmed (NAME); clean up anyway? (yes or no) ` | R27 |
| `process-error` | `HOST runs 64 programs for edom already`; the choke point's refusals | R52, R87 |
| message | `rg is not installed on HOST` | R95 |
| `file-error` | `helia works on notes on this machine` | R97 |
| `not-granted` | the grant question naming the host | R115 |
| remote control | `HOST is not connected` | R116 |
| agent `Fail` | `not an absolute path`, `too many requests`, `the bytes did not arrive whole`, `more than N entries` | R37, R38, R40, R42 |
| agent `Refused` | `edom-ptyd's file service speaks versions A to B` | R32 |

## 7. Security

- **Principal.** ssh and `ssh -G` run as `Core("remote")` with `/usr/bin/ssh` in its core
  list (R9, R13). A program on a host runs as the principal that asked for it, checked at
  the choke point as a local one (R87). On the host everything runs as the ssh user.
- **The door on the host** is ssh's login; the agent's services need no token (R31), since
  whoever can run the relay there is that user already.
- **Credentials** are ssh's: its config, keys and agent; edom stores nothing (R19); ssh's
  questions reach only owner-only prompts and only for the owner's own connects (R15 to
  R18).
- **Untrusted input** is everything a host sends: bounded by R34, R38, R39, R42, R43, R52,
  R78, R118, R121; cleaned where shown (R117); confined to its host (R92, R99, R106,
  R119); never trust (R114).

### Attackers

| Attacker | Can reach | Cannot | Choke point | Test |
|---|---|---|---|---|
| A malicious or compromised host (its files, its agent, its sshd, its programs) | file contents up to the visit limit, names with control and bidi characters, listings up to the limits, paths outside what was asked, fake stats and hashes, program output, watch events, ssh's keyboard-interactive prompt text, language-server messages; everything edom writes to it (the texts saved there, R102) | write a local file other than its buffers' auto-save and undo files (R72, R122); read a local file or the editor's environment (R88, R122); start a local program (R122, R123); make anything trusted or granted (R114); spoof edom's prompts and messages (R117, R18's `HOST asks:` prefix); name a file on another host or here (R92, R99, R106, R119); hold the editor's thread (R124); grow memory or threads past the bounds (R121, R78, R52, R136, R139; not met: D14, D17) | the files wire's reader (R34), `shown_name`, `FileName` (R8), the choke point (R87) | untested |
| A network attacker | the ssh connection | anything ssh's host keys protect: an unknown key is an owner's question showing it (R18), a changed one ssh refuses | ssh | untested |
| A local process of the same user | everything the user can do, including running ssh and reading the askpass token from ssh's environment | nothing more than the user can (threat model: out of scope) | none | untested |
| Another local user | nothing | the askpass socket (private directory, peer uid, token, R16) | R16 | untested |
| A guarded package | remote files covered by its own remote `file` grant | another host's files, local files through a remote grant, remote files through a local grant, programs on a host without both grants (R115) | principals' file commands, the choke point | untested |
| Remote control (`edom-ctl`) | opening a remote file on a connected host | making a connection (R116) | R116 | untested |
| A malicious repository on a host | nothing until its remote directory is trusted | running code from it untrusted (R87, R111) | the choke point's `runs_code_from` | untested |

## 8. Performance

- **P1** The editor's thread MUST NOT wait on a host or on `ssh -G` at all (R124); visiting
  a remote file costs it what making an empty buffer costs. No test.
- **P2** A remote read or save MUST stream: at most one `CHUNK_MAX` per request in flight
  beyond the buffer's own rope and the 1 MiB mux window. No test.
- **P3** With a warm connection, a `Stat` MUST cost one round trip and a visit two (`Read`,
  `Realpath`, sent together). No measurement.
- **P4** Memory per connection is bounded by the stat cache (R78), 64 requests and 64
  programs (R38, R52), 4096 watches (R43) and each channel's 1 MiB window. No test.
- **P5** Auto-revert of remote buffers MUST cost no network traffic while files do not
  change and the agent can watch (R43, R80). No test.

## 9. Conformance

Phase 1 was built on 2026-11-22 (decision 0168). Its tests run over an in-process host: the
editor's transport is a pair of sockets whose far end runs the relay's mux and the agent on
a temporary directory of the test's (`core/tests/remote_files.rs`); no ssh runs and no host
is reached, except in `a_real_host_over_ssh_when_the_owner_asks`, which runs only when the
owner names a host in `EDOM_TEST_SSH_HOST` and skips otherwise. `F` is
`core/tests/remote_files.rs`; `N` is `core/src/remote/name.rs`; `H` is
`core/src/remote/hub.rs`; `DIR` is `core/src/remote/dir.rs`; `W` is
`terminal/src/ptyd/files.rs`; `A` is `terminal/src/ptyd/agent.rs`; `FC` is
`terminal/src/ptyd/files_client.rs`; `V` is `core/src/remote/visit.rs`; `M` is `terminal/src/ptyd/mux.rs`; `C` is
`lisp/control/tests/control-test.rkt`; `TR` is `core/tests/terminal_remote.rs`; `RT` is
`terminal/tests/remote.rs`; `EX` is `terminal/src/ptyd/exec.rs`; `RE` is
`core/src/remote/exec.rs`; `P` is `core/src/process.rs`.

| Rule | Test |
|---|---|
| R1, R2 | `N::tests::names_that_look_remote_are_parsed_and_others_are_local`, `C::"remote file names, without connecting"` |
| R3, R4 | `N::tests::broken_names_are_refused_and_say_how_to_quote` |
| R5, R6 | `N::tests::a_typed_name_drops_what_precedes_a_double_slash_host_and_all` |
| R6 | `F::a_local_directory_that_looks_remote_is_quoted_and_connects_nowhere` |
| R8 | `F::a_remote_name_is_never_a_local_path` |
| R9 | `N::tests::canonical_and_shown_names`, `H::tests::ssh_g_says_the_user_and_port`, `F::a_remote_file_opens_at_once_and_fills_when_its_text_comes` |
| R10 | `N::tests::canonical_and_shown_names`, `F::a_remote_file_opens_at_once_and_fills_when_its_text_comes` |
| R11 | `N::tests::canonical_and_shown_names` |
| R12 | `F::a_remote_file_opens_at_once_and_fills_when_its_text_comes` |
| R13 | `H::tests::ssh_runs_with_the_host_after_its_options_and_batch_only_in_the_background`, `F::a_real_host_over_ssh_when_the_owner_asks` |
| R15 | `H::tests::ssh_runs_with_the_host_after_its_options_and_batch_only_in_the_background` |
| R21 | `F::an_unreachable_host_leaves_a_placeholder_and_revert_tries_again`, `F::an_owners_request_to_a_down_host_tries_once` |
| R23, R25 | `F::a_save_whose_answer_was_lost_is_settled_by_its_hash_on_reconnect` |
| R24 | `F::a_relay_of_mux_1_carries_no_files_and_says_so` |
| R27 | `F::cleaning_up_a_connection_ends_it_and_its_buffers_come_back` |
| R28, R29 | `M::tests::the_editor_speaks_mux_1_and_2_and_names_services_only_in_2`, `F::a_relay_of_mux_1_carries_no_files_and_says_so` |
| R32 | `A::tests::a_hello_outside_the_versions_is_refused_with_the_range` |
| R34 | `W::tests::every_message_goes_both_ways`, `W::tests::broken_frames_are_refused_before_anything_is_allocated` |
| R35, R36 | `W::tests::every_message_goes_both_ways` |
| R37 | `W::tests::only_absolute_clean_paths_are_acted_on`, `A::tests::paths_that_are_not_absolute_and_clean_are_refused` |
| R38 | `A::tests::paths_that_are_not_absolute_and_clean_are_refused`, `FC::tests::many_requests_at_once_each_get_their_own_answer`, `FC::tests::requests_given_up_free_their_slots` |
| R39 | `A::tests::a_file_is_read_in_chunks_and_written_atomically_with_its_mode`, `FC::tests::many_requests_at_once_each_get_their_own_answer` |
| R40 | `A::tests::a_file_is_read_in_chunks_and_written_atomically_with_its_mode`, `A::tests::a_write_cut_off_by_the_end_of_the_channel_leaves_the_target_as_it_was`, `FC::tests::many_requests_at_once_each_get_their_own_answer`, `F::saving_writes_the_host_atomically_and_marks_the_buffer_saved` |
| R41, R42 | `A::tests::listings_are_bounded_and_removal_does_not_follow_links` |
| R43 | `A::tests::watches_project_roots_and_programs`, `FC::tests::watch_events_reach_their_watch_and_roots_must_be_above`, `F::a_file_changed_on_the_host_reverts_its_unmodified_buffer` |
| R44, R45 | `A::tests::watches_project_roots_and_programs` |
| R46 | `A::tests::a_hello_outside_the_versions_is_refused_with_the_range` |
| R47 | `A::tests::a_cancelled_write_is_aborted` |
| R53, R54, R55, R58 | `F::a_remote_file_opens_at_once_and_fills_when_its_text_comes` |
| R57 | `F::an_unreachable_host_leaves_a_placeholder_and_revert_tries_again` |
| R59 | `F::a_remote_directory_is_listed_and_its_files_visited` |
| R61, R63, R64 | `F::saving_writes_the_host_atomically_and_marks_the_buffer_saved` |
| R62, R65 | `F::a_file_changed_on_the_host_is_asked_about_and_its_text_kept_here_first` |
| R67, R68 | `F::a_save_whose_answer_was_lost_is_settled_by_its_hash_on_reconnect` |
| R68 | `F::a_save_after_one_that_did_not_happen_is_still_sent` |
| R72 | `F::a_file_changed_on_the_host_is_asked_about_and_its_text_kept_here_first`, `F::a_hosts_secret_files_are_kept_nowhere_here` |
| R77, R78 | `H::tests::the_stat_cache_is_timed_and_forgets_what_edom_changes` |
| R79, R80 | `F::a_file_changed_on_the_host_reverts_its_unmodified_buffer` |
| R83 | `F::a_remote_directory_is_listed_and_its_files_visited` |
| R84 | `DIR::tests::the_part_being_completed_starts_after_the_hops_or_the_last_slash`, `F::completion_lists_a_remote_directory_off_the_editors_thread` |
| R85 | `DIR::tests::the_part_being_completed_starts_after_the_hops_or_the_last_slash` |
| R86 | `F::saving_writes_the_host_atomically_and_marks_the_buffer_saved` |
| R105 | `F::a_remote_file_opens_at_once_and_fills_when_its_text_comes` |
| R107, R108, R109 | `F::a_session_brings_remote_buffers_back_unread_until_shown` |
| R111 | `N::tests::a_remote_root_covers_its_host_below_it_only` |
| R117, R118 | `DIR::tests::names_a_host_sends_are_kept_only_when_they_can_be_shown` |
| R119 | `FC::tests::watch_events_reach_their_watch_and_roots_must_be_above` |
| R120 | `FC::tests::an_answer_out_of_turn_ends_the_channel` |
| R122 | `F::a_remote_name_is_never_a_local_path` |
| R126 | `F::a_file_changed_on_the_host_is_asked_about_and_its_text_kept_here_first` |
| R70 | `F::every_save_command_saves_a_remote_buffer` |
| R73, R74 | `F::recover_file_brings_back_a_remote_buffers_auto_save` |
| R133 | `F::the_editor_asks_for_mux_2_and_an_old_relay_once_more`, `M::tests::a_relay_writes_what_the_editor_reads` |
| R134 | `FC::tests::an_event_crossing_an_unwatch_is_ignored` |
| R135 | `F::a_broken_files_channel_leaves_the_connection_up` |
| R136 | `H::tests::watch_events_are_bounded_at_the_editor` |
| R137 | `FC::tests::requests_given_up_free_their_slots` |
| R138 | `FC::tests::empty_frames_without_end_are_broken` |
| R142 | `F::a_question_of_an_attempt_that_ended_is_closed` |
| R160 | `F::an_owners_request_to_a_down_host_tries_once` |
| R161 | `F::a_local_directory_that_looks_remote_is_quoted_and_connects_nowhere`, `core/tests/terminal.rs::a_reported_directory_that_looks_remote_starts_no_connection`, `packages/api/tests/api.rs::a_path_from_a_package_never_names_a_host` |
| R162 | `F::a_hosts_secret_files_are_kept_nowhere_here` |
| R163 | `F::commands_in_a_remote_buffer_do_not_act_here` |
| R164 | `F::every_save_command_saves_a_remote_buffer` |
| R165 | `F::write_file_of_a_remote_buffer_to_a_local_name_makes_it_local` |
| R166 | `F::recover_file_brings_back_a_remote_buffers_auto_save` |
| R167 | `V::tests::a_look_started_during_a_save_is_dropped_after_it` |
| R168 | `V::tests::a_failed_save_of_an_unconfirmed_buffer_keeps_it_unconfirmed`, `F::a_save_after_one_that_did_not_happen_is_still_sent` |
| R169 | `F::a_broken_files_channel_leaves_the_connection_up` |
| R144 | `A::tests::two_channels_saving_one_file_take_different_temporary_names` |
| P1, P3 | `F::remote_operations_on_the_editors_thread_stay_quick` (a timing check: it fails only under `EDOM_TIMING=1`) |

Built and untested: R7 (jump hops as `-J`, checked only in ssh's arguments), R14 (the
attempt's clock without the time a question is open), R16 to R19 (the askpass socket, the
helper `edom-askpass` and the owner-only prompt), R20 and R22 (terminals and files on one
connection: the terminals' tests pass over it, none checks that both share it), R26 (closing
a connection nothing used for ten minutes), R30, R31, R33, R56 (a second name resolving to
the same file), R60 (D4), R66, R69, R70, R71 (the states, checked only through the others),
R73, R75 (remote undo histories by canonical name), R76, R81, R82 (a remote directory's
watch), R87 to R104 (programs on hosts: phases 2 and 3, not built), R106, R110,
R112 to R116, R121, R123 to R125, R127 to R132, P2, P4, P5.

Untested (fifth pass, 2026-11-22), after the remote fixes (branch `remote-fixes`): R139
(the settling's hash bounded by the length sent: not visible from the editor), R140, R141,
R143 (divergent: D18, D19, D21), R170 to R172 (divergent: D40, D41), and R136's
one look in flight per buffer (the rate is checked, the coalescing is not). R68's test
still settles only a save the host did write; R168's tests add the one it did not (D23).

Not built in phase 1: R48 to R52 (the `exec` service; the relay refuses `exec`, R29), R74
(recovering a remote file while its host is unreachable), R87 to R104 and R106 (programs,
language servers, direnv and terminals in a remote directory), R129 (the host key kept
with a trusted root), the copy and move between two hosts or between here and a host of
R83, and the methods offered after `/` of R85. See §10.

Phase 2 was built on 2026-11-22 (decision 0170), over the same in-process host, whose
relay also serves `exec` channels: the host's programs are shell scripts of the test's in
`ROOT/usr/bin`, which the agent finds on its `PATH` and runs in `ROOT/...`; the editor's own
programs are scripted (`MemProcesses`), so that a program run here instead would be seen.
`X` is `core/src/remote/exec.rs`; `E` is `terminal/src/ptyd/exec.rs`; `EC` is
`terminal/src/ptyd/exec_client.rs`; `F`, `W`, `FC` as above.

| Rule | Test |
|---|---|
| R25 | `EC::tests::a_dropped_link_ends_the_program_with_no_code_and_says_why`, the distribution's a_link_dropped_mid_run_ends_the_program_and_fails_the_job |
| R47 | `EC::tests::a_kill_from_here_ends_it_at_once`, `F::a_cancelled_program_ends_on_the_host` |
| R48 | `E::tests::every_exec_message_goes_both_ways`, `E::tests::a_program_runs_in_its_directory_with_the_agents_environment_changed_as_asked`, `E::tests::a_program_on_a_pty_on_the_host` |
| R49 | `E::tests::an_unset_wins_over_a_set_and_a_later_set_over_an_earlier`, `E::tests::a_program_runs_in_its_directory_with_the_agents_environment_changed_as_asked`, `E::tests::nothing_starts_without_its_directory_or_its_program`, `F::a_program_runs_on_the_host_in_its_directory_and_nothing_runs_here` |
| R50 | `E::tests::every_exec_message_goes_both_ways`, `E::tests::a_program_runs_in_its_directory_with_the_agents_environment_changed_as_asked`, `E::tests::standard_input_reaches_the_program_and_a_signal_its_group`, `E::tests::a_program_on_a_pty_on_the_host` |
| R51 | `E::tests::a_program_ends_when_its_channel_does`, `EC::tests::a_dropped_link_ends_the_program_with_no_code_and_says_why`, `EC::tests::a_kill_from_here_ends_it_at_once`, `F::a_cancelled_program_ends_on_the_host`, the distribution's a_link_dropped_mid_run_ends_the_program_and_fails_the_job |
| R52 | `F::a_host_runs_at_most_64_programs_for_edom` |
| R45 | `E::tests::nothing_starts_without_its_directory_or_its_program` |
| R86 | the distribution's magit_status_runs_git_on_the_host_in_the_remote_repository, `F::the_pickers_list_the_project_with_the_hosts_rg` |
| R87 | `F::a_program_runs_on_the_host_in_its_directory_and_nothing_runs_here`, the distribution's an_untrusted_remote_repository_runs_nothing, `F::colon_bang_runs_on_the_host_of_the_buffer` |
| R88 | `X::tests::what_names_this_machine_is_never_sent_to_a_host`, `F::a_program_runs_on_the_host_in_its_directory_and_nothing_runs_here` |
| R89 | `F::a_program_runs_on_the_host_in_its_directory_and_nothing_runs_here` |
| R90 | `EC::tests::a_kept_standard_error_is_kept_to_its_limit_and_output_is_read_in_order`, `F::a_programs_output_is_bounded_as_a_local_ones` |
| R91 | `EC::tests::input_written_before_the_start_arrives_after_it_and_a_failed_start_says_why` |
| R92 | the distribution's magit_status_runs_git_on_the_host_in_the_remote_repository, `F::the_pickers_list_the_project_with_the_hosts_rg` |
| R93 | `X::tests::a_remote_path_is_made_of_its_items_in_order_without_relative_entries`, `F::a_program_runs_on_the_host_in_its_directory_and_nothing_runs_here` |
| R94 | the distribution's magit_status_runs_git_on_the_host_in_the_remote_repository, the distribution's an_untrusted_remote_repository_runs_nothing, the distribution's a_link_dropped_mid_run_ends_the_program_and_fails_the_job |
| R95 | `F::the_pickers_list_the_project_with_the_hosts_rg` |
| R96 | `F::colon_bang_runs_on_the_host_of_the_buffer`, `F::terminals_and_terminal_run_in_a_remote_buffer_are_the_hosts` |
| R106 | `F::terminals_and_terminal_run_in_a_remote_buffer_are_the_hosts` |
| R111, R112 | the distribution's an_untrusted_remote_repository_runs_nothing |
| R115 | `F::a_guarded_package_runs_nothing_on_a_host` |
| R121 | `EC::tests::a_kept_standard_error_is_kept_to_its_limit_and_output_is_read_in_order`, `F::a_programs_output_is_bounded_as_a_local_ones` |
| R173 | `W::tests::every_message_goes_both_ways`, `FC::tests::the_agents_own_environment_is_read_by_name`, `F::a_program_runs_on_the_host_in_its_directory_and_nothing_runs_here` |
| R87, R111 | `F::the_choke_point_refuses_a_hosts_code_untrusted_or_elsewhere` |
| R174 | `P::tests::a_command_on_a_host_never_runs_here` |
| R176 | `F::a_terminal_on_a_host_passes_the_choke_point` |
| R177 | `TR::a_remote_terminals_directory_stays_on_its_host` |
| R178 | `FC::tests::a_read_past_its_limit_is_given_up`, `FC::tests::given_up_ids_are_not_forgotten` |
| R179 | `RT::the_relay_ends_its_programs_before_it_exits` |
| R180 | `EX::tests::a_signal_is_never_queued_behind_input` |
| R181 | `F::a_hosts_printed_paths_stay_on_that_host`, the distribution's a_hosts_commit_template_is_never_a_file_here |
| R182 | `F::the_login_shells_path_is_waited_for_within_the_timeout_once` |
| R183 | `RE::tests::starting_slots_are_per_host` |
| R184 | `F::cleaning_up_a_connection_that_runs_programs_asks_first` (the program on the host ends too, D61) |
| R185 | `F::a_directory_no_one_named_connects_nowhere` |
| R186 | `F::trust_of_a_remote_root_is_checked_where_the_host_resolves_it` |
| R187 | `F::every_buffer_whose_event_was_dropped_is_looked_at` |
| R188 | `F::watches_come_back_after_the_files_channel_breaks` |
| R189 | `F::a_host_with_no_relay_is_logged_into_once` |
| R190 | `F::a_local_path_shown_is_quoted` |
| R191 | `EX::tests::input_past_the_bound_is_kept_and_its_stop_is_told`, `terminal/src/ptyd/exec_client.rs::tests::a_program_that_stopped_taking_its_input_fails_the_next_write`, `core/tests/process.rs::a_send_to_a_program_that_stopped_taking_its_input_fails_and_says_so` |
| R192 | `F::a_code_directory_from_the_home_or_missing_is_resolved_on_the_host_or_refused`, `F::terminal_run_on_a_host_is_trusted_where_the_host_resolves_its_directory` |
| R193 | `F::cleanup_names_the_terminals_it_leaves_running_and_asks_only_about_what_it_ends` |
| R194 | `core/src/terminal/remote.rs::tests::a_reported_host_is_the_terminals_own_by_name_or_whole_address` |
| R195 | `H::tests::dropped_watches_are_looked_at_within_two_seconds_under_steady_events` |
| R196, R197 | the distribution's the_mode_line_shows_the_branch_of_a_repository_on_a_host |
| R198, R200 | the distribution's a_hunk_is_staged_unstaged_and_discarded_on_a_host, the distribution's a_failed_or_cut_apply_on_a_host_leaves_the_index_and_no_patch |
| R199 | the distribution's an_interactive_rebase_on_a_host_writes_its_list_there |
| R201 | the distribution's ret_on_a_hunk_visits_a_hosts_file_at_its_line |
| R202 | the distribution's a_hunk_is_staged_unstaged_and_discarded_on_a_host, the distribution's a_failed_or_cut_apply_on_a_host_leaves_the_index_and_no_patch, the distribution's an_interactive_rebase_on_a_host_writes_its_list_there, the distribution's a_running_rebase_on_a_host_is_seen_and_its_list_edited_there, the distribution's majutsus_ignore_on_a_host_writes_the_hosts_gitignore |
| R203 | the distribution's the_mode_line_shows_the_branch_of_a_repository_on_a_host, the distribution's the_mode_line_shows_the_bookmark_of_a_jj_workspace_on_a_host |
| R204, R205, R206 | unchecked (eighth pass, 2026-11-24; D69 in part, D75, D76) |
| R207 | `tests/integration/tests/boundary.rs::a_remote_control_clients_keys_are_not_the_owners` (the mark a connect reads, through the socket) |

Phase 2 built and untested: R174 (the local runners' and the daemon's refusal is checked
only through the tests that see nothing run here; round 6 tests it on its own, see the
table), R175 (`printed_path`, used by magit's git
directory; no test of its own), and the `tramp-own-remote-path` item of R93 (assembled by
the tested function; the login shell is not run by a test). Not built in phase 2: R97 to
R104 (language servers, envrc, agda on hosts: phase 3), R106's OSC 7 and OSC 8 from a remote
terminal (as the terminals have them), and what §10's D43 to D52 say.

Sixth pass (2026-11-23):

- R87's and R174's checks at the choke point (`ProcessAccess::check`,
  `core/src/process.rs:557-600`) are untested on their own, as the phase-2 report says:
  every test of a remote program either trusts the directory first or is refused by the
  feature's own question (magit's, `:!`'s) or by the guarded refusal in `procs.rs` before
  the choke point is reached; no test hands `spawn_as` an untrusted remote `runs_code_from`,
  or one on another identity or on this machine. The choke point's check is a backstop no
  test isolates (D64).
- What the cited tests check, narrower than their rows: R87, the feature's trust question
  only; R92, relative printed paths only (rg's `notes.txt`, `./src/main.rs`), the magit
  test asserting the view's directory, not that `--absolute-git-dir`'s answer is a remote
  name; R96, `terminal-run`'s trust question in a remote buffer is untested (its test
  trusts first); R106, only that `terminal` and `terminal-run` open on the host's daemon,
  nothing of OSC 7 or OSC 8; R115, the guarded refusal of D47, not R115 as written; R160,
  `F::an_owners_request_to_a_down_host_tries_once` accepts one or two attempts
  (`(1..=2).contains(&tried)`), where the rule says exactly one; R164, `C-x C-s`, `:w`,
  `:up`, `save_all_file_buffers` and the restart's refusal, not `:wq`, `:x`, `:wa`,
  `save-some-buffers`, the degraded mode's `s`, or a save that outlasts the 5 s wait;
  R174, only that `MemProcesses` saw nothing (neither `RealProcesses`' refusal nor
  `prepare_pty`'s is called with a remote command); R133, only a relay too old, not a host
  with no `edom-ptyd` (D67); R137, the freed slots, not a late answer ignored; R51, only
  over the in-process host, where the relay never exits (D56).
- Untested: R176 to R190. Round 6 (2026-11-23): each has its test in the table above.

Version control's files on a host (2026-11-24): R196 to R203 are tested over the
in-process host with this machine's git run as the host's (`HostGit` in `F`: host paths
in its arguments and sequence editor taken under the test's root). Not tested: R198's
hard link losing a race to another creator (the agent's `Absent` is otherwise tested by
`A`'s write tests), R196's and R197's refusal to connect (the connection is always up
when the status or a file was read first), R201's later visit winning over an earlier
one, R203 for a worktree's `.git` file, and the remote-control hold of R203 (as vc R22's
is for local ones). `FC::tests::a_read_past_its_limit_is_given_up` failed 77 times in 100
under CPU load before D74's fix and 0 in 100 after.
- R164's 5 s wait (`save_remote_buffers_waiting`, `core/src/files.rs:1955-2002`) busy-polls
  on the editor's thread inside `save_all_file_buffers`: a bounded wait on a host from the
  editor's thread at quit and restart, R70's intent, which R124 does not name as an
  exception. Recorded, not a divergence.

## 10. Divergences

- **D1 (design, R126).** R72 as first written made FLAT from the canonical name by
  [files R45](../core/files.md#R45)'s escaping, which keeps case and non-ASCII letters as
  they are: on the Mac's default volume two remote names that differ only in case or
  normalization would share one auto-save file. R126 corrects the design; nothing is
  built. The same holds for local names on a case-sensitive volume (an external disk or
  a disk image formatted case-sensitive), whose two files' auto-saves meet in the data
  volume's `auto-save` directory: that is [files](../core/files.md)' to state.

- **D2 (phase 1, R42).** As first written, a listing with more than its limit sent its last
  `Entries` with `more` 0 and then `Fail` 6: a second answer to a request that had ended, which
  R120 makes an error. Built and now specified: every `Entries` frame of a listing cut short
  says `more` 1, and its answer ends with `Fail` 6 `more than N entries`, the entries sent
  being kept.
- **D3 (phase 1, R6, R8).** A local path whose first component looks like hops
  (`/ssh:h:/x` quoted as `/:/ssh:h:/x`) parses as local, but every local file access refuses
  a path whose text looks remote (the file access's one check, which keeps a host's name
  from ever being taken as a path here): such a file cannot be opened. Nothing of the owner's
  is named so.
- **D4 (phase 1, R60).** `read_file` of a remote name (Lisp's, a package's) is refused
  (`P is on another machine: visit it to read it`) instead of answering through a callback:
  the package API has no callback form yet.
- **D5 (phase 1, R62).** The auto-save written before a remote save is written by the save's
  own thread, through the same file access and with the same name and header as the
  auto-save writer's, not by that writer: the save waits for it without a round trip to the
  writer's thread.
- **D6 (phase 1, R43).** The agent watches by polling each watched file's stat every second
  (the poll R43 allows an agent without a kernel facility), on every host: inotify and
  kqueue are not used yet.
- **D7 (phase 1, §3.4).** The control Lisp's and elisp-lite's `file-remote-p` parse names
  without IPv6 hosts and, with CONNECTED, answer `nil` (they do not ask the core which
  connections are ready).
- **D8 (phase 1, R83, R85, R125).** A remote directory buffer is the core's, with dired's
  long format and its keys for visiting, going up, listing again, making a directory,
  deleting, renaming and copying on the same host; marks, and copying or moving between hosts
  or between here and a host, are not built. `/` offers no methods at a file prompt. A command
  that would edit a remote buffer being read is refused as by any read-only buffer
  (`Buffer is read-only`), not with R125's message.
- **D9 (phase 1, R112, R129).** A remote directory's trust question names it as its
  canonical name, without its project root on the host, and no host key is kept with a
  trusted remote root: R129 is not built. Nothing runs on a host in phase 1, so no question
  about a remote directory is asked yet.
- **D10 (phase 1, R77, R84).** The stat cache is kept, filled by reads and forgotten as R77
  says, but nothing reads it yet: a prompt's listings are kept by directory for
  `remote-file-name-inhibit-cache` seconds instead, and visits, saves and reverts must not use
  it. Its readers (dired's marks, programs' lookups) come with phase 2.

Fifth pass (2026-11-22): the wire, the agent and the shared connection. D2 and D6 were
checked against the code and hold (`terminal/src/ptyd/agent.rs:503-620`: every frame
before the last says `more`; `:855-881`: the poll). D3, D4, D5 and D7 to D10 are the core's
and were left to that part of the pass.

- **D11 (R133, R132; version skew).** Resolved (remote fixes, 2026-11-22): `edom-ptyd --mux` writes `edom-ptyd mux 1\n` and `--mux=N` the lower of N and its own (`mux_version_asked`, `terminal/src/ptyd/mux.rs`); the editor sends `--mux=2` and, when a relay says nothing (one too old to know the flag), tries once more with `--mux` (`Connection::attempt`, `core/src/remote/hub.rs`). As found: The relay always writes `edom-ptyd mux 2\n`
  (`terminal/src/ptyd/mux.rs:39`) and the editor sends a bare `--mux`
  (`core/src/remote/hub.rs:580`). An edom from before mux 2 looks for the exact bytes
  `edom-ptyd mux 1\n` (the fourth pass's `find_preamble`), so a host whose `edom-ptyd` is
  updated breaks that edom's remote terminals: it waits out its connect timeout and says
  something printed too much. R132's claim that relays may be newer does not hold.
- **D12 (R134, R120; a race in ordinary use).** Resolved (remote fixes, 2026-11-22): the editor's side: an event that crosses a watch's start or its unwatch is ignored, and a watch is forgotten when its `Unwatch` is answered (`route`, `unwatch`, `terminal/src/ptyd/files_client.rs`). The agent may still send an event before the watch's `Done`; the editor no longer takes it as out of turn. As found: `FilesClient::unwatch`
  (`terminal/src/ptyd/files_client.rs:728-731`) forgets the watch before the `Unwatch` is
  sent, and the agent's poll (`terminal/src/ptyd/agent.rs:855-881`) may send an `Event` for
  it meanwhile; `route` (`files_client.rs:182-188`) takes that as out of turn and ends the
  channel, failing every request in flight on it. The watch's start races the same way: the
  agent sets the watch (`agent.rs:831-850`) before the request's thread sends `Done`
  (`agent.rs:425-427`, after `run` returns), and the poll may send an `Event` first. Killing
  the buffer of a file that changes every second (a log, a build's output) can end the
  files channel, and with D13 the terminals to that host.
- **D13 (R135, R25).** Resolved (remote fixes, 2026-11-22): the end of the files channel on a live transport leaves the connection `ready` (`Connection::ended`); the next request opens a new files channel on the same mux, at most once a second, and sets the watches again (`Connection::files`, `remote_files_reopened`). As found: `Connection::ended` (`core/src/remote/hub.rs:1091-1118`) makes the
  connection `lost` whenever the files channel ends, whether or not the mux lives; the next
  file request then reconnects (`hub.rs:766-770`), and `connect` closes the live mux first
  (`hub.rs:847-849`), ending every remote terminal's channel on it (they reattach, R22, but
  the owner sees each lost). The branch of `files` that would open a new files channel on a
  live mux (`hub.rs:719-737`) is never reached after an `ended`. An owner's reconnect may
  also ask for the password again.
- **D14 (R136; a host can exhaust the editor's threads).** Resolved (remote fixes, 2026-11-22): a connection hands the editor at most 10 events a second, the first dropped going on as an overflow (`Connection::event`); a buffer has at most one look in flight for watch events, those meanwhile making one more (`remote_look_for_watch`). As found: Each `Event` posts to the
  editor (`hub.rs:1120-1139`; the inbox, `hub.rs:294-301`, is unbounded) and each makes
  `remote_reread` start a thread (`core/src/remote/visit.rs:963-988`, `hub::spawn("look",
  ...)`) with no look in flight checked; the editor never limits the rate R43 asks of the
  agent. A malicious or broken agent sending events for a watched file as fast as the link
  carries them (about 100 000 a second in 1 MiB of frames) makes the editor's thread run a
  closure and start a thread per event, the threads queueing behind R38's 64 slots: memory
  and threads grow without bound until thread creation fails across the editor.
- **D15 (R137, R38).** Resolved (remote fixes, 2026-11-22): a request with no answer in the timeout is given up: removed from those in flight, its slot freed, cancelled (a cancel takes no slot), its late frames ignored; the wait for a slot is bounded by the same timeout (`FilesClient::next`, `give_up`, `request`). As found: `next` (`terminal/src/ptyd/files_client.rs:239-251`) gives up after
  `ANSWER_TIMEOUT` but leaves the request in `pending` and its slot taken; only an answer
  frees it. After 64 requests a host never answers (a hung NFS mount there, a `Read` of a
  file on it), `request` (`files_client.rs:410-425`) waits for a slot with no deadline:
  every later visit, save, listing and settle to that host hangs (off the editor's thread,
  but the buffers stay `reading` or `saving` until `tramp-cleanup-connection`).
- **D16 (R138, R121).** Resolved (remote fixes, 2026-11-22): an empty `Entries` with `more` and an empty `Chunk` are broken frames, and a listing stops at its limit (`FilesClient::list`, `read`). The 10-minute bound on a whole answer is not built; each frame's 120 s is. As found: `list` (`files_client.rs:501-541`) reads `Entries` until one says
  `more` 0, keeping no more than its limit but reading on; `read` (`files_client.rs:545-590`)
  takes `Chunk`s of 0 bytes. A host that sends empty frames without end holds the request's
  thread and slot for ever (each frame within the 120 s of R137).
- **D17 (R139).** Resolved (remote fixes, 2026-11-22): the editor's side: the settling's `Hash` is asked with the length sent as its limit (`remote_settle_async`, `save_remote`), so a grown file is refused before it is read. The agent still reads a file whole (within the limit asked) to hash or send it. As found: The settle of an unconfirmed save asks `Hash` with no limit
  (`core/src/remote/visit.rs:1381`, `u64::MAX`), and the agent reads the whole file into
  memory first (`terminal/src/ptyd/agent.rs:622-643`, with a capacity of the file's length
  at `:635`); `Read` does the same up to the visit limit before its first chunk. A file
  grown to many gigabytes on the host while a save was unconfirmed makes the relay allocate
  that much; when it dies, every terminal channel of that connection ends with it.
- **D18 (R140).** `begin` and `commit` (`terminal/src/ptyd/agent.rs:674-785`) always write
  a new file and rename it over the target (`:771`): the target's group becomes the
  directory's or the user's, a hard link to it keeps the old text, a file of another
  user (group-writable, in a group-writable directory) becomes the ssh user's, and extended
  attributes and ACLs go. A dangling link (`:683`, `canonicalize(..).unwrap_or(real)`) is
  replaced by a regular file. Local saves keep these ([files](../core/files.md), FILES-0025);
  remote ones change them and say nothing.
- **D19 (R141; one stalls the other).** The relay's `on_open` runs on the thread that reads
  the editor's frames (`terminal/src/ptyd/mux.rs:359-368`) and, for a terminal, connects to
  the daemon and may start it and wait for it (`mux.rs:854-866`, `connect_or_start` at
  `:858`). Meanwhile no frame of any channel is read: a save or a read in flight stops, and
  the editor's writes to ssh stop once the pipe fills.
- **D20 (R142).** Resolved (remote fixes, 2026-11-22): each question carries its attempt's end; when the attempt ends the helper is told no, the questions waiting are dropped and the one open is closed with `HOST: the connection attempt ended`, and an answer typed after is not sent (`answer_one`, `remote_questions_ended`, `core/src/remote/askpass.rs`). As found: The askpass `Server` is dropped when the preamble comes or the attempt
  fails (`drop(ask)` in `Connection::attempt`, `core/src/remote/hub.rs`), which stops new
  questions, but a question already handed to the editor stays queued or open
  (`core/src/remote/askpass.rs:186-200`, waiting up to 10 minutes; `remote_ask_next` asks
  queued ones later): the owner can be asked `HOST asks: ...password:` for an ssh that has
  gone.
- **D21 (R143, R18; unsure).** `answer_one` treats only `confirm` as a yes-or-no question
  (`core/src/remote/askpass.rs:173`) and asks everything else as a secret
  (`askpass.rs:254-261`). As this pass reads OpenSSH, its host-key question carries no hint,
  so it is asked as a secret: the owner types `yes` or a fingerprint as bullets; and a `none`
  notice is asked as a question that stays open after ssh has ended its helper.
- **D22 (R144, low).** Resolved (remote fixes, 2026-11-22): the temporary-name counter is the relay process's (`TEMP_NEXT`, `terminal/src/ptyd/agent.rs`). As found: Each files channel makes its own `Agent`, whose temporary-name
  counter starts at 0 (`terminal/src/ptyd/agent.rs:136-146`, the name at `:704-709` with the
  relay's pid): two channels of one relay saving one file at once both try
  `.NAME.edom-PID-0.tmp`, and the second fails with `File exists`.
- **D23 (conformance, R38, R120, R68).** Resolved (remote fixes, 2026-11-22): R38 by `FC::tests::requests_given_up_free_their_slots` (64 requests at once, the 65th served); R120's crossing events by `FC::tests::an_event_crossing_an_unwatch_is_ignored`; R68's save the host never wrote by `F::a_save_after_one_that_did_not_happen_is_still_sent`. `CHUNK_MAX` stays untested. As found: The test cited for R38
  (`A::tests::paths_that_are_not_absolute_and_clean_are_refused`) sends three requests and
  checks paths only: the 64-request limit and `CHUNK_MAX` are untested on both sides. R120's
  test checks only an answer to an id never sent, not a second answer, an event of no watch,
  or a frame of the wrong kind. R68's test settles only a save the host did write; the save
  the host never wrote (hash differs, the buffer stays modified) is untested.
- **D30 (phase 1, R160, R21, R69). An owner's request on a host that is down tries for
  ever.** Resolved (remote fixes, 2026-11-22): a request starts at most one attempt of its own and then fails with its reason (`Connection::files`). As found: `Connection::files` (`core/src/remote/hub.rs:711-776`) loops: on `Failed` with
  `owner` it calls `connect(owner)` again whatever happened (`:757-765`), and on `Idle` and
  `Lost` too (`:766-770`); nothing counts the attempts and no deadline ends the loop. Every
  owner's request (`find-file` from a key, `revert-buffer`, `save-buffer`, a dired
  operation, file-name completion typed at a prompt) on a host that refuses, times out or
  asks a password the owner does not give starts ssh again and again on its thread, each
  attempt asking ssh's question again (R18), for as long as edom runs. A save's job holds the
  connection's save queue (`Connection::queue`, `:640-669`), so every later save to that
  host waits behind it, and the buffer stays `saving` (no further save, R61). R21's test
  (`an_unreachable_host_leaves_a_placeholder_and_revert_tries_again`) opens the file outside
  a key (a background connect) and reverts only once the host is up, so it never runs this.
- **D31 (phase 1, R164, R70). A restart forgets remote buffers' changes.** Resolved (remote fixes, 2026-11-22): `save_all_file_buffers` hands every modified remote buffer over and waits at most 5 s, counting one not saved (`save_remote_buffers_waiting`); `save-buffer` and evil's `:w`, `:up`, `:x` and `:e` take a remote buffer's file (`buffer_file_name`); killing buffers asks about a modified remote one (`holds_unsaved_work`). The quit's question still counts remote saves in flight as unsaved buffers rather than waiting for them. As found:
  `save_all_file_buffers` (`core/src/files.rs:1898-1918`), which `save-buffers-restart-edom`
  (`:2091-2095`) and the degraded mode's `s` (`shell/src/app.rs:1659-1663`) run, saves only
  `modified_file_buffers`, the local visits; a modified remote buffer is neither saved nor
  counted as failed, and the restart (`request_restart`, `core/src/editor.rs:1281-1284`,
  which asks nothing) goes on. The session brings the buffer back `not-read` (R107) and its
  text from the host: the edits are only in the last auto-save file, which nothing can
  recover (D32). Evil's `:w`, `:wq`, `:x` and `:up` with no name say `No file name` in a
  remote buffer (`write_command`, `core/src/evil/ex.rs:774-776`, from `buffer_file`, R12),
  so the owner's own save key fails there; `:wa` saves them (`write_all`, `:822-824`). No
  quit or restart waits for remote saves in flight (R70): `confirm_quit`
  (`core/src/files.rs:1809-1830`) counts them only as buffers with unsaved changes.
- **D32 (phase 1, R166, R73, R74). Remote auto-save data cannot be recovered.** Resolved (remote fixes, 2026-11-22): `recover_file` of a remote name reads its `#H#` file, the first line compared byte for byte, found by the canonical name or, for a name as the start's message shows it, as the one file of that host and path; the text goes in once the buffer's text came (`recover_remote_file`). The unreachable host of R74 is not built: the recovery waits for the text. As found:
  `recover_file` (`core/src/auto_save.rs:740-765`) takes the name as a local path
  (`self.absolute`, `canonical_of`) and looks under the local naming (`auto_save_target` of
  `auto_save.rs`), never under R72's `#H#` with its `R CANONICAL` line
  (`core/src/remote/visit.rs:250-258`): for a remote name it says `No auto-save data`.
  Yet `auto_save_check` (`core/src/auto_save.rs:684-711`) tells the owner at start that `M-x
  recover-file brings it back`. With D31, what a crash, a restart or a quit with unsaved
  remote changes leaves is a file only its hash names.
- **D33 (phase 1, R161, R8). A program's output can make edom connect to any host.** Resolved (remote fixes, 2026-11-22): a local terminal's OSC 7 path that looks remote is ignored; a file prompt quotes a local directory that looks remote (`/:PATH`); `Ed::visit_file`, `Ed::open_file` and `xref-go-back` take a path here (`visit_local_file`, `open_local_file`). As found: A local
  terminal's OSC 7 report sets the terminal's directory to its path, unchecked
  (`reported_dir` and its use, `core/src/terminal.rs:360-388`, `:1715-1721`): any program
  whose output reaches the terminal (`cat` of a downloaded file included) can make it
  `/ssh:attacker.example:/x`. That buffer's `default_directory_name` is then
  `FileName::Local` of that text (`core/src/remote/mod.rs:211-222`), and `find-file` puts
  it into the prompt unquoted (`abbreviate_path`, `core/src/files.rs:1665-1668`); the
  prompt lists its candidates at once (`minibuffer_match`, `core/src/minibuffer.rs:1269-1276`),
  so `remote_completions_cached` (`core/src/remote/dir.rs:678-724`) parses the text as a
  remote name and lists it as the owner (an owner's connect, R15): `C-x C-f` in that
  terminal runs ssh to the attacker's host with the owner's user name and keys offered,
  askpass ready to show the host's password question, and `ForwardAgent` if the owner's
  `~/.ssh/config` sets it for every host. The same re-parsing of a local `Path`'s text
  (`remote_target`, `core/src/remote/mod.rs:174-187`, in `visit_file` and `open_file`,
  `core/src/files.rs:912-930`) turns any local path from a program (a language server's
  `file:///ssh:...` location, a printed path) into a connection when it is visited.
- **D34 (phase 1, R162, R72, R75). A host's secret files are kept here.** Resolved (remote fixes, 2026-11-22): `remote_is_secret` takes the host's home from its `Welcome`, and every directory above the file before that is known; the undo history uses it too. As found:
  `remote_is_secret` (`core/src/remote/visit.rs:918-922`) and `undo_history_target`
  (`core/src/undo_history.rs:520-531`) call `secret_file(local, None)`; with no home,
  `secret_file` (`:363-383`) skips every place of `SECRET_DIRS` (`.ssh`, `.aws`, `.kube`,
  `.docker`, `.gnupg`, `.password-store`, `.config/gh`, `.config/dcli`). Editing
  `/ssh:h:~/.aws/credentials` or `~/.kube/config` on a host writes its text to the Mac's
  auto-save directory (by the auto-save writer, `core/src/auto_save.rs:463-491`, and before
  each save, `visit.rs:744-753`) and its deleted text into the undo history file.
- **D35 (phase 1, R163, R96, R106, R12). Commands in a remote buffer work on this machine.** Resolved (remote fixes, 2026-11-22): in a remote buffer evil's `:!`, `:r`, `:w NAME`, `:cd`, `terminal`, `terminal-new`, `terminal-run`, `terminal-project`, `project-find-file`, `project-search`, `search-directory` and `delete-this-file` with a typed name refuse with R163's message (`directory_here`, `core/src/remote/mod.rs`); `:pwd` says the host's directory. Not yet: the Lisp file prompts, `C-x 5 f`'s typed name, and a remote terminal's directory (R106). Reopened in part (sixth pass): a remote terminal's directory becomes local, D53; resolved again (round 6, D53). As found:
  The core's `default_directory` (`core/src/files.rs:557-572`) gives a remote buffer the
  editor's working directory or the home here (`buffer_file` is `None`, R12). Its callers
  then act here: evil's `:!CMD` runs `/bin/sh -c CMD` here in that directory after a trust
  check of it (`core/src/evil/ex.rs:1569-1575`); `:w NAME`, `:r NAME` and `:e NAME` name
  files here (`:787`, `:1934`); `terminal` and `terminal-run` start a local shell
  (`core/src/terminal.rs:936-940`, `:960`); the pickers' project files and search run `rg`
  here (`project_root`, `core/src/pickers/mod.rs:250-262`, `:1067`, `:1192`, `:1233`,
  `:1259`); `C-x 5 f`, the Lisp file prompts and the current file's commands expand typed
  names here (`core/src/window/commands.rs:552`, `core/src/lisp_read.rs:243`,
  `core/src/this_file.rs:55`, `:183`). A remote terminal's OSC 7 directory is a local path
  too, so `find-file` there names a file here (R106). The owner who types `:!make clean` in
  a remote buffer cleans whatever is in his home directory here.
- **D36 (phase 1, R165). `write-file` of a remote buffer makes it local and remote at once.** Resolved (remote fixes, 2026-11-22): `write_file` drops the remote visit, watch and auto-save state when it writes the buffer to a local name. As found:
  `write_file` (`core/src/files.rs:1405-1460`) refuses a remote target but not a remote
  buffer: written to a local name it gains a local visit (`self.visits.insert`, `:1448`)
  while its remote visit stays, so `buffer_file` sees the local file (packages start their
  servers on it), `save_buffer` still saves to the host (`:1103-1106`), and both auto-save
  writers keep it.
- **D37 (phase 1, R167). Answers of earlier requests are applied to later ones.** Resolved (remote fixes, 2026-11-22): a save's answer bumps the buffer's token, so a look or settling started before it is dropped, and a settling posts only while its token is the buffer's; a look older than the buffer's stamp is not applied. As found:
  `remote_settle_async` (`core/src/remote/visit.rs:1171-1200`) posts `remote_settle` with no
  token; `remote_settle` (`:885-915`) settles whatever `visit.sent` is when it runs, so a
  settling of save A that arrives after save B was handed over and became
  `save-unconfirmed` marks B saved (`remote_mark_written`, its auto-save file removed) on A's
  hash. `remote_reread` (`:963-989`) starts a look in any state, capturing the token, and
  `remote_looked` (`:991-1001`) checks only the token and the state when the answer comes:
  a look started while a save was in flight (a watch event, a focus-in) whose answer comes
  after `Written` replaces the buffer's text with the file as it was before the save,
  marks it saved and removes its auto-save file; the edits are only in undo, and the next
  save writes the old text back.
- **D38 (phase 1, R168, R68). A save of a buffer whose save was not confirmed forgets it.** Resolved (remote fixes, 2026-11-22): a failed save of an unconfirmed buffer leaves it unconfirmed; when settling finds the earlier save did not happen, the new save is sent with the visited stamp (it stayed `saving` for ever before). As found:
  `save_remote` (`core/src/remote/visit.rs:1376-1399`) returns `Failed` when the `Hash`
  fails, and the connection's failure is `Failed` too (`:1381-1384`); `remote_saved`
  (`:834-839`) then makes the buffer `loaded`: the mode line no longer says `save
  unconfirmed`, nothing settles it at the next reconnect, and the next save's
  precondition is the stamp from before the first save. When settling finds the first save
  did not happen (`Settled`, `:809-813`), the new save is not sent: the owner must save
  again.
- **D39 (phase 1, R169, R135, R24; the same fault as D13). A bad answer on the files channel ends the host's terminals.** Resolved (remote fixes, 2026-11-22): as D13. As found:
  `Connection::ended` (`core/src/remote/hub.rs:1091-1118`) makes a `ready` connection `lost`
  when its files channel ends, whether or not the transport lives (`:1104-1106`); the next
  file request then finds `Lost` and calls `connect` (`:766-770`), which closes the old mux
  first (`:846-849`), and every terminal channel on it with it.
- **D40 (phase 1, R170, R10, R109). A typed user makes a name canonical.**
  `RemoteName::is_canonical` (`core/src/remote/name.rs`) needs only every hop's user and an
  absolute local name, and `identity()` reads a missing port as 22. So `/ssh:me@devbox:/x`,
  typed where `~/.ssh/config` gives devbox `Port 2222`, is stored at once (session, R109)
  and given identity port 22 (`visit_remote_in`, `core/src/remote/visit.rs:283-345`) until
  its read says otherwise; trust's and grants' `covers` (`name.rs`, `core/src/trust.rs:113-138`,
  `core/src/grants.rs:256-269`) compare it as port 22 although its connection goes to 2222.
- **D41 (phase 1, R171, R172, D7).** The control Lisp's `remote-hop-rx`
  (`lisp/control/library.rkt`, `file-remote-p`) takes a user or host starting with `-`, a
  port up to 99999, and any local name, relative ones included; elisp-lite's
  (`lisp/elisp-lite/lib/files.el:61-84`) likewise. elisp-lite's file primitives
  (`lisp/elisp-lite/files.rkt`) give a remote name's text to Racket's file functions as a
  local path (on the Mac `/` is not writable, so writes fail; reads say the file does not
  exist).
- **D42 (phase 1, R27, R131, R108, R55).** `tramp-cleanup-all-connections`
  (`core/src/remote/mod.rs:654-667`) calls `remote_cleanup_now` for each connection
  without R27's question about an unconfirmed save (the save is still settled at the next
  connect). R131's limit of 4 connections for a guarded package is not built, and
  `Hub::connection` (`core/src/remote/hub.rs:389-423`) keeps an idle entry for every
  identity ever named, without bound. A session saved while a buffer is `not-read` or
  `unreachable` writes the placeholder's point, not the point kept for after the read
  (R108). The packages are not told of a remote buffer filled (no `find-file-hook`, no
  `packages_file_opened`, R55), which keeps R128 but is not what R55 says.
- **D3, D4, D5, D7 to D10, rechecked (fifth pass).** They hold as written. D3: `FileAccess::check` refuses every path whose text looks remote  (`core/src/fs.rs:457-466`). D4: `read_file` refuses a remote name  (`core/src/files.rs:950-962`). D5: the save's own thread writes the auto-save file  before `save_remote` (`core/src/remote/visit.rs:742-765`). D7: as written, and see D41.  D8: as written. D9: `Trust::resolve` of a remote name is its text (no `Realpath`,  `core/src/trust.rs:150-158`) and no host key is kept. D10: the stat cache is filled  (`lock_cache_put`) and forgotten, and nothing reads it (`StatCache::get`, `core/src/remote/hub.rs:170`, has no caller  outside its test).

- **D43 (phase 2, R15, R160).** A program started on a host whose connection is not up
  connects in batch mode, whoever asked: the process choke point does not know whether the
  owner's own command started it. In the owner's use the host is connected already (he has
  a buffer of it open); a host that needs a password then says `HOST is unreachable` until a
  file of it is visited or reverted.
- **D44 (phase 2, R94).** Resolved (2026-11-24, decision 0174): what the porcelains read or write as files in a repository on a host goes through the files service there (R196 to R203): the mode line's branch or bookmark, magit's hunk and line staging, unstaging, discarding and applying in status and diff buffers (the patch written in the git directory on the host, removed after), the interactive rebase's list written and read there, a rebase, merge, cherry-pick or revert in progress seen there, and majutsu's ignore; `RET` on a diff's line visits the host's file at that line. Not yet: `MERGE_MSG` for a merge's commit message (magit reads it here, so on a host the message is git's default), and the hunks of a jj change (as locally, decision 0171). As found: Version control on a host runs git and jj there, with their
  output's paths made remote names, but what the porcelains read or write as files in the
  repository goes through this machine's file access, which refuses every remote name: on a
  host the mode line shows no branch (its lookup looks for `.jj` and `.git` here), magit
  does not see a rebase, merge or cherry-pick in progress, staging a hunk (a patch file
  written in the git directory) and the interactive rebase's list fail with `P is on another
  machine`, and majutsu's ignore writes nothing. Files and whole changes are staged and
  committed.
- **D45 (phase 2, R112).** The trust question for `:!` and `terminal-run` in a remote
  buffer names the buffer's directory, not its project on the host (D9: the remote
  directory is its own root until the trust of its project is specified); magit and
  majutsu ask about the repository's root.
- **D46 (phase 2, R106).** A terminal in a remote directory is opened only on a host of
  one hop on ssh's port (the terminals name a host as `USER@HOST`); in a directory on a
  host reached through a jump host or another port, `terminal` and `terminal-run` refuse
  with `A terminal on NAME is not possible yet` rather than open one here.
- **D47 (phase 2, R115).** A guarded package's program with a remote directory is refused
  (`may not run PROGRAM on another machine`) whatever grants it has: the question that would
  give it both grants is not built.
- **D48 (phase 2, R88, R93, R103).** No project environment applies to a program on a
  host: the envrc package's environments are this machine's (phase 3); its `PATH` is
  `tramp-remote-path`'s alone.
- **D49 (phase 2, R89).** `installed` of a remote command answers `None` (cannot tell)
  until the host has answered its `Which`, which is asked then in the background; a feature
  that asks once does not see the answer.
- **D50 (phase 2, R48, R50).** The exec service's `Fail` 66 is `u8 kind, message`, without
  the request id of the file service's: a channel carries one program. A relay of mux 2
  that does not serve `exec` (phase 1's) closes the channel saying `unknown service exec`;
  the program then fails with `HOST: unknown service exec ...`, and the connection is not
  touched.
- **D51 (phase 2, R92, R95).** The pickers' preview of a file on a host shows nothing (it
  reads the file here, which refuses a remote name); choosing it visits it on the host.
- **D52 (phase 2, R96, R163).** The commands of R163 other than `:!`, `terminal`,
  `terminal-run`, the pickers and `project-root` keep what R163 says of them (refused in a
  remote buffer) until each is taught the host.

### Sixth pass (2026-11-23)

The fifth pass's resolved entries were checked against the code: D11, D12, D13 and D39,
D14, D15 (for timeouts; see D55), D16, D17, D20, D22, D23, D30 to D34 and D36 to D38 hold.
D35 holds for remote files and directories and is reopened for remote terminals (D53).
D30's test is weaker than R160 (§9).

- **D53 (phase 2, R177, R106, R163; D35 reopened in part; serious). A remote terminal's
  directory becomes a directory here.** Resolved (round 6, 2026-11-23): a terminal whose program lives in a host's daemon keeps its directory as a remote name on that host: it starts in the host's home (`/ssh:HOST:~`) when opened by host name, an OSC 7 report whose host is empty, `localhost` or the hop's host (by short name) moves it to that path on the same host, and a report naming another host or not parsing is ignored, never taken as a path here (`remote_terminal_dir`, `remote_reported_dir`, `core/src/terminal/remote.rs`; `Editor::terminal_update`). A report from a host whose own name differs from its ssh alias is ignored too, so its terminal keeps the directory it started in. Test: `TR::a_remote_terminals_directory_stays_on_its_host`. As found: A terminal opened in a remote directory starts with
  that remote name as its directory (`open_remote_terminal_at`,
  `core/src/terminal/remote.rs:602-650`), but the first OSC 7 report its shell sends
  (`file://devbox/home/me/x`) sets the terminal's directory to the local path `/home/me/x`
  (`Editor::terminal_update`, `core/src/terminal.rs:1724-1734`: only a path whose text looks
  remote is dropped; the host is kept apart in `remote_host`). `default_directory_name`
  (`core/src/remote/mod.rs:233-260`) then answers `Local`, so in that terminal `:!CMD`
  (`core/src/evil/ex.rs:1575`), `terminal-run`, `find-file`, the pickers and `:cd` act on
  this machine in a directory of the same name, after a trust check of the local path.
  Terminals opened by host name start with the relative local `~`
  (`core/src/terminal/remote.rs:535`) and are not remote buffers even before a report. A
  shell that reports its directory (fish by default; zsh or bash set up for it, starship,
  vte.sh) turns a remote terminal into a local one after its first prompt; on a host laid
  out as this Mac (another Mac, `/Users/me/src/...`) `:!make clean` typed there runs here.
  `F::terminals_and_terminal_run_in_a_remote_buffer_are_the_hosts` checks neither case.
- **D54 (phase 2, R176, R87, R174; medium). `terminal-run` on a host bypasses the choke
  point.** Resolved (round 6, 2026-11-23): a terminal started in a host's daemon (`terminal`, `terminal-run`, `terminal-remote`) is checked first as `$SHELL -l [-c LINE]` in its remote directory for `Core("terminal")`, with `runs_code_from` that directory for a command line, through `ProcessAccess::check` (code hold, trust, grant, on-behalf, policy); nothing is sent to the host when it is refused (`remote_terminal_check`). Test: `F::a_terminal_on_a_host_passes_the_choke_point`. As found: In a remote directory `terminal-run` and `terminal` start the shell through the
  host's terminal daemon (`open_remote_terminal_at`, `core/src/terminal/remote.rs:602-674`,
  from `core/src/terminal.rs:968`), not through `ProcessAccess::check`: the command's own
  `trusted_or_ask` (`core/src/terminal.rs:946`) is its only check. The code hold after
  remote control's `open`, the `Core("terminal")` grant, the on-behalf principal and the
  policy are not consulted, where a local `terminal-run` passes them (`runs_code_from`,
  `core/src/terminal.rs:985`, through `spawn_pty`). A remote-control `run` of
  `terminal-run` with a host directory runs any command line there under the owner's
  trust answer, with no process grant of remote control's.
- **D55 (R178, R137, R121; low). Requests the editor stops reading keep their slots, and
  given-up ids are forgotten.** Resolved (round 6, 2026-11-23): a read whose chunks pass its limit is given up as one with no answer is (`give_up`: slot freed, late frames ignored); the ids given up are kept until their last answer (`Value` included) and, when 4096 are held, the files channel is closed to be opened again rather than the set emptied (`forget_answers_of`). Tests: `FC::tests::a_read_past_its_limit_is_given_up`, `FC::tests::given_up_ids_are_not_forgotten`. As found: A `Read` whose chunks pass its limit is cancelled but not
  given up (`self.cancel(id)`, `terminal/src/ptyd/files_client.rs:685`): it stays in
  flight with its slot taken until the agent ends it, and nothing times it out. A host that
  goes on sending chunks takes the slots one read at a time; after 64, every request to it
  waits out the answer timeout and fails. `cancel` and `give_up` (`files_client.rs:512-553`)
  empty the whole `given_up` set once it holds 4096 (`GIVEN_UP_MAX`), and an id leaves it
  only on a final answer (`route`, `:212-232`), whose list leaves out `Answer::Value` (a
  given-up `Getenv` stays until a clear). After a clear, a late answer to an earlier request
  is taken as out of turn and ends the files channel (reopened by R169; the requests in
  flight on it fail).
- **D56 (R179, R51; serious). The relay exits without ending its programs.** Resolved (round 6, 2026-11-23): the relay keeps its agent channels and their programs (`ptyd::exec::Channels`); when its input ends it sends every program `SIGHUP`, waits for the channels up to `HANGUP_GRACE` and half a second, sends `SIGKILL` to what is left and waits a second more, and only then returns; an exec channel's own thread now waits for its program's end or kill rather than leaving the kill to a detached thread, and the files channels are waited for so their temporary files are removed (`relay`, `serve_exec_in`, `serve_files_in`). Test, with the relay as a child process: `RT::the_relay_ends_its_programs_before_it_exits`. As found: `relay`
  (`terminal/src/ptyd/mux.rs:883-898`) waits at most 5 s, and only for daemon channels
  (`carrying`), then returns, and the process exits. Each exec channel's `SIGHUP`
  (`terminal/src/ptyd/exec.rs:714-719`) is sent only if that channel's thread sees the end
  before the exit, and the `SIGKILL` 2 s later comes from a thread the exit kills. The
  programs run under `setsid` (`exec.rs:507`), so sshd's hangup does not reach them. After a
  dropped link, a quit or `tramp-cleanup-connection`, a cancelled `git`, `make` or test run
  goes on running on the host, and a quiet one never gets `SIGPIPE`. R51's tests use the
  in-process host, where the relay never exits. The same exit can leave R40's temporary
  files behind.
- **D57 (R180, R51, R50; medium). A program that stops reading its input cannot be
  stopped.** Resolved (round 6, 2026-11-23): the agent no longer waits on the program's input: standard input waits in a queue the channel's reader never blocks on, and a program that leaves 16 MiB untaken has its input closed (`Feed`, `terminal/src/ptyd/exec.rs`), so `Signal` frames and the close are always read. The editor's kill still sends its `Kill` frame only when the writer is free, but always closes the channel, which the agent now sees and answers with the hangup and the kill. Test: `EX::tests::a_signal_is_never_queued_behind_input`. As found: The agent's channel loop hands `Stdin` to a queue of 16 (`exec.rs:699`,
  `to.send(bytes)` blocks) whose thread is blocked writing to a full pipe; later `Signal`
  and close frames are then never read and the hangup never sent (`exec.rs:691`,
  `:716-719`). On the editor's side `ExecControl::kill` sends its `Kill` only if `try_lock`
  of the writer succeeds (`terminal/src/ptyd/exec_client.rs:349`), and the writer thread
  holds that lock while it waits on the mux window. The kill frees the slot here while the
  program runs on the host. This reaches piped programs fed by `process-send` (the owner's
  Lisp now; agda and language servers in phase 3).
- **D58 (R181, R92, R175; serious against a malicious host). The pickers join a host's
  output onto the root's text.** Resolved (round 6, 2026-11-23): the pickers' and embark's file names go through `printed_file` (R175's `printed_path`) in `picker_finish`, the preview, embark's targets, its exports and `exported_places` (wgrep): a printed `/ssh:me@attacker.example:/x` is the file of that name on the same host, never a connection elsewhere. magit's commit template is no longer read from this machine for a repository on a host (it was: `/Users/me/...` or `~/...` named by the host's git config was read here into the message). Tests: `F::a_hosts_printed_paths_stay_on_that_host`, `F::a_hosts_commit_template_is_never_a_file_here`. As found: `picker_finish` (`core/src/pickers/mod.rs:1010`, `:1020`,
  `:1032`) and embark (`core/src/pickers/embark.rs:133-135`, `:390`, `:499`, `:516`,
  `:670-673`) build file names with `root.join(path)`. A host's `rg` that prints
  `/ssh:me@attacker.example:/x` gives exactly that name, since `join` of an absolute path
  replaces the root; `open_file` (`core/src/files.rs:939-946`) parses it as a remote name
  and makes an owner's connect to attacker.example, offering the owner's keys, askpass
  ready, and agent forwarding if the owner's config sets it for every host. `printed_path`
  is used only for magit's git directory (`packages/magit/src/git.rs:322`). The attacker
  table's "name a file on another host: cannot" does not hold for the pickers.
- **D59 (R182, R93; medium, with `tramp-own-remote-path`). The login shell's `PATH` is
  waited for with no deadline.** Resolved (round 6, 2026-11-23): one search for a connection's `PATH` at a time, the others waiting for its answer, which is kept (`path_search_begin`, `path_search_end`); the login shell is killed at `tramp-connection-timeout` and gives no `PATH` (`login_shell_path`). Test: `F::the_login_shells_path_is_waited_for_within_the_timeout_once`. As found: `login_shell_path` (`core/src/remote/exec.rs:239-244`)
  does `read_to_end` then `wait` with no timeout, and `remote_path` (`:184-201`) keeps no
  search in flight, so every start runs another shell. A `.profile` that starts a daemon
  holding standard output (some `gpg-agent` or `keychain` setups) hangs every program's
  start on that host; each holds an exec slot and a starting slot, and with D60 no program
  starts on any host once the starting slots are taken.
- **D60 (R183; low). One stuck host holds every host's starts.** Resolved (round 6, 2026-11-23): the starting slots are counted per host (64 each), and `installed`'s `Which` has 8 of its own per host (`Starting::take`, `take_which`). Test: `RE::tests::starting_slots_are_per_host`. As found: `STARTING`
  (`core/src/remote/exec.rs:47`, `:375-394`) is global, and `installed` takes a slot for its
  background `Which` (`:494`).
- **D61 (R184, R27; medium). Cleanup ends running programs without asking.** Resolved (round 6, 2026-11-23): `tramp-cleanup-connection` asks `HOST runs N programs for edom (git, make, ...); end them?` when the connection carries exec channels or terminals `terminal-run` started there that still run (the exec channels' programs are named, `Connection::exec_programs`), before the unconfirmed-save question; `tramp-cleanup-all-connections` asks once for all. Test: `F::cleaning_up_a_connection_that_runs_programs_asks_first`. As found:
  `tramp_cleanup_connection` asks only about an unconfirmed save
  (`core/src/remote/mod.rs:640-667`); `remote_cleanup_now` (`:669`) closes the transport
  while magit's `git rebase`, a `jj` operation or a `:!` runs there, which can leave
  `.git/index.lock` or a rebase half done; with D56 the program may instead go on.
- **D62 (R185, R161, D43; medium, a hazard no built feature reaches). Any text that looks
  remote runs a program on that host.** Resolved (round 6, 2026-11-23): the remote runner refuses a program whose directory's identity has no connection in this run (`HOST is not connected: ...`) before any ssh (`RemoteRunner::named`); a connection exists only for names R161 lets name a host. A package's `DefaultDirectory` text that looks remote may still make a buffer's directory a remote name, but nothing runs there until something connected. Test: `F::a_directory_no_one_named_connects_nowhere`. As found: `is_remote` (`core/src/remote/exec.rs:58-60`) takes
  the `dir`'s text, and `launch` connects in batch mode (`:271-281`). R161's facade test
  covers `visit_file` only; nothing covers `ProcessCommand.dir`.
  `default_directory_name` (`core/src/remote/mod.rs:250-256`) takes any package
  `DefaultDirectory` provider's remote-looking text as a host. A feature that builds a
  directory from a local program's output makes edom ssh to the host it names with the
  owner's keys and run the program there. vc's repository root is the only provider today,
  and it holds names R161 allows.
- **D63 (R186, R111, D9; medium). Trust of a remote root is checked by text.** Resolved (round 6, 2026-11-23): before a program that runs code from a remote directory starts, the agent resolves that directory (`Realpath`) and the resolved name must be trusted too; the program then runs in the resolved directory when it is that directory (`resolved_code_dir`, `launch`). `..` is still resolved lexically when the name is parsed; the program runs in that lexical directory, so trust and place agree. Test: `F::trust_of_a_remote_root_is_checked_where_the_host_resolves_it`. As found: The choke
  point's remote `code_from` branch (`core/src/process.rs:557-600`) uses `trust.allows` on
  the name's text; `pinned` skips remote commands, and `Trust::resolve` of a remote name is
  its text (D9). Phase 2 runs code there, so a link in a trusted repository on a host
  (committed, or into `/tmp` on a shared host) carries trust to where it points. `..` is
  resolved lexically (`core/src/remote/name.rs:236`), which differs from the host when a
  component is a link. Case and normalization differences on the host only fail closed
  (the owner is asked again).
- **D64 (conformance, R87, R111, R174).** Resolved (round 6, 2026-11-23): tested in isolation: `F::the_choke_point_refuses_a_hosts_code_untrusted_or_elsewhere` (untrusted remote code, trust per host, code from another machine in four directions, no connection made) and `P::tests::a_command_on_a_host_never_runs_here` (`RealProcesses`' `spawn`, `spawn_piped`, `spawn_pty` and `installed`, `prepare_pty`, and the choke point without a remote runner). As found: The choke point's remote trust refusal and its
  other-identity `code_from` refusal (`would run code from ... on another machine than its
  own`, `core/src/process.rs:557-577`) are not tested in isolation (§9). R174's refusal by
  the local runners and the daemon (`not_here`, `process.rs:1023-1031`; `prepare_pty`) is
  checked only through tests that see nothing run here.
- **D65 (R187, R136; medium, ordinary use). Watches whose events were dropped are never
  looked at.** Resolved (round 6, 2026-11-23): a connection keeps the watches whose events it dropped; the first drop of a second tells the editor when that second ends, and the editor then looks at them as overflowed (`take_dropped`, `remote_dropped_due`, `remote_overflow_poll`); an overflowed buffer (R136's or the agent's `Event` 3) is looked at again every `auto-revert-interval`, at least 5 s, and the front end is woken for it (`next_timer_due`). Test: `F::every_buffer_whose_event_was_dropped_is_looked_at`. As found: `Connection::event` (`core/src/remote/hub.rs:1284-1297`) passes the first 10
  events a second, turns the 11th into `Overflow` for that event's watch only, and drops
  every later one without posting. `remote_watch_event` (`core/src/remote/visit.rs:1310-1315`)
  takes `Overflow` as one look, and nothing polls overflowed watches. With twelve or more
  buffers of a host open, a `git checkout` there leaves buffers showing text that is no
  longer the file's, with nothing said; a save is refused by its stamp precondition
  (`visit.rs:818`), so nothing is overwritten. `H::tests::watch_events_are_bounded_at_the_editor`
  checks only the bound.
- **D66 (R188, R135; low). Watches stay off after the files channel reopens.** Resolved (round 6, 2026-11-23): a files channel that ends on a live transport while it had watches is opened again on a thread as soon as R169's floor lets it, and its watches set again (`remote_files_reopen`, `Connection::reopen_files`). Test: `F::watches_come_back_after_the_files_channel_breaks`. As found:
  `Connection::ended` (`hub.rs:1248-1276`) clears every watch (`:1269`) when the files
  channel ends on a live transport; they are set again only by `remote_files_reopened`
  (`core/src/remote/mod.rs:625-630`), posted from `Connection::files` (`hub.rs:788-797`)
  when a later request reopens the channel. Until a focus-in or a command asks the host for
  something, no buffer of that host auto-reverts.
  `F::a_broken_files_channel_leaves_the_connection_up` does not check the watches.
- **D67 (R189, R133, R160; low to medium). A host with no relay is logged into twice.** Resolved (round 6, 2026-11-23): R133's second try is made only when the first relay's output says an old relay's usage (`usage: edom-ptyd`); ssh failing, a refused login and a host with no `edom-ptyd` are not asked again. This also mends R133 for a real old relay: its usage reaches the editor through ssh's standard error, which made the reader's message the usage rather than `did not answer`, so the second try was never made outside the tests. Test: `F::a_host_with_no_relay_is_logged_into_once` (and `F::the_editor_asks_for_mux_2_and_an_old_relay_once_more`, whose old relay now says its usage). As found:
  `Connection::attempt` (`hub.rs:1128-1149`) runs ssh again with `--mux` whenever the first
  error holds `did not answer`, which the preamble reader says for any end of output
  (`terminal/src/ptyd/mux.rs:384-387`): ssh failing, the login refused, no `edom-ptyd`, or
  an old relay. The second run shares the attempt's askpass: a host with password login and
  no `edom-ptyd` asks the password twice per attempt and counts two failed logins.
- **D68 (R190, R161; low, display only). A local path that looks remote is shown as a
  remote name.** Resolved (round 6, 2026-11-23): `abbreviate_path` shows a local path whose text looks remote as `/:PATH`; `abbreviate_name` shows a remote name kept as text (trust's roots) as a remote name. Test: `F::a_local_path_shown_is_quoted`. As found: `abbreviate_path` (`core/src/files.rs:605-612`) shows such a path as a
  remote name in messages (`Downloaded PATH`, a local directory quoted by D3); only the
  find-file prompt quotes (`files.rs:1692-1696`). No file access takes the text as remote
  (D3).

### Seventh pass (2026-11-24)

Round 6's resolved entries were checked against the code. D53 (`remote_reported_dir`,
`core/src/terminal/remote.rs:210-233`; `Editor::terminal_update`, `core/src/terminal.rs:1729-1740`),
D54 (`remote_terminal_check`, `core/src/terminal/remote.rs:584-600`, called before anything
is sent at `:613` and `:723`), D55 (`forget_answers_of`, `give_up`,
`terminal/src/ptyd/files_client.rs:193-205`, `:553-564`), D56 (`relay`,
`terminal/src/ptyd/mux.rs:886-904`; `Channels::end_all`, `terminal/src/ptyd/exec.rs:1051-1061`),
D57 for the stop (the frames are read on whatever the program does, `exec.rs:704-731`; but
see D69 for the input itself), D58 (`printed_path`, `core/src/remote/name.rs:514-537`,
through `printed_file`, `core/src/pickers/mod.rs:60`; the local walk of the pickers refuses
remote text in `FileAccess::check`, `core/src/fs.rs:457-466`), D59 (`remote_path`,
`core/src/remote/exec.rs:191-212`), D60, D61 (for exec channels; see D71 for terminals), D62
(`RemoteRunner::named`, `exec.rs:560-581`), D63 for exec channels (`launch`,
`exec.rs:331-370`; reopened for terminals, D70), D64, D65 (with D73's delay), D66 (with the
note that `reopen_files`, `core/src/remote/hub.rs`, gives up after three tries and leaves
the watches off until a request reopens the channel, as before), D67 and D68 hold.
D61's test `F::cleaning_up_a_connection_that_runs_programs_asks_first` checked the editor's
handle ending after `yes`, not the program on the host (R179's own test does that); since
round 7 it also waits for the program on the host to be gone. Its fake host's relay did
not do what the real one does at its end (end its programs, `Channels::end_all`) and its
input did not end when the editor's mux closed (ssh's does): the harness now does both, and
the test passes; it failed on the harness of before (the program ran on), not on the code.

- **D69 (R191, R180, R50; medium, data cut short). Input past 16 MiB is truncated without
  a word.** Reopened in part (eighth pass, 2026-11-24: the stop is said only to a later
  send; see the eighth pass's D69 below). Resolved (round 7, 2026-11-24, decision 0175): `Feed::push` refuses the frame
  that would pass the bound and keeps what it accepted, which the writer writes before it
  closes the input; the channel's loop sends `StdinStopped` 84 once (R50) and drops later
  `Stdin` frames. The exec client's writer then fails (`on HOST stopped taking its input`),
  and the process layer keeps that reason, so every later `process-send` fails with
  `PROGRAM on HOST stopped taking its input`. Tests:
  `EX::tests::input_past_the_bound_is_kept_and_its_stop_is_told`,
  `exec_client.rs::tests::a_program_that_stopped_taking_its_input_fails_the_next_write`,
  `core/tests/process.rs::a_send_to_a_program_that_stopped_taking_its_input_fails_and_says_so`.
  As found: `Feed::push` (`terminal/src/ptyd/exec.rs:764-780`) empties the queue, input the
  agent had already accepted included, and closes the program's input when a push would
  pass `STDIN_PENDING_MAX` (`exec.rs:44`); the channel's loop then drops every later
  `Stdin` frame (`exec.rs:712-717`) and nothing is said to the editor, whose
  `process-send` goes on succeeding. The agent takes `Stdin` frames off the channel at
  once, so the mux window never holds the editor back: any program that reads more slowly
  than the link delivers (a REPL or `psql` fed a large region by `process-send-region`, a
  language server busy indexing in phase 3) sees its input end after an arbitrary prefix,
  as though that were all it was sent, and acts on it. R180 allows dropping input only once
  the channel closes. Found by reading.
- **D70 (R192, R186, R176; D63 reopened in part; medium). A terminal's code directory on
  a host is trusted by its text.** Resolved (round 7, 2026-11-24, decision 0175):
  `resolved_code_dir` (`core/src/remote/exec.rs`) makes a name written from the home
  absolute under the agent's home and refuses one the host does not have or cannot resolve
  (`DIR cannot be resolved on HOST (WHY): ...`); `launch` checks the resolved name's trust
  (`resolved_trusted`). `terminal-run` in a host's daemon resolves its code directory on the
  create thread (`trusted_code_dir`, called from `remote_create`,
  `core/src/terminal/remote.rs`) and starts the session in what it resolved to, or says
  `[Not started: WHY]` in the buffer and ends it. A root trusted by its `~` text no longer
  lets code run (decision 0175). The agent's `Realpath` resolves a missing last name
  through its parent and answers found: the directory is then looked at (`Stat`) and one
  that is not there, or not a directory, refused (found in round 7's run). Left: a code
  directory written from the home (`/ssh:me@h:~/repo`) is refused at the choke point by its
  text, since `RemoteName::covers` judges only absolute names, before the host could
  resolve it; R192 asks that it be resolved and then judged, so `:!` in a terminal opened
  by host name is refused even inside a root trusted by its absolute name. Tests:
  `F::a_code_directory_from_the_home_or_missing_is_resolved_on_the_host_or_refused`,
  `F::terminal_run_on_a_host_is_trusted_where_the_host_resolves_its_directory`. As found: R186's resolution is made only in `launch`
  (`core/src/remote/exec.rs:331-370`), for exec channels. `terminal-run` and `terminal` on
  a host pass `remote_terminal_check` (`core/src/terminal/remote.rs:584-600`), which checks
  `runs_code_from` the directory's text through `ProcessAccess::check` and then has the
  daemon start the shell there (`open_remote_terminal_at`, `:687`): a link under a trusted
  root on the host that points outside it carries the trust to where it points, which D63
  was about. Separately, `resolved_code_dir` (`exec.rs:420-440`) answers `Ok(None)` for a
  code directory written from the home (`:427-428`) and for one the host says does not
  exist (`:437`), and `launch` then starts the program with the text's trust alone
  (`:368`): `:!` in a terminal opened by host name (`/ssh:me@h:~`) is checked so. Found by
  reading.
- **D71 (R193, R184; low). Cleanup asks to end terminals it leaves running.** Resolved
  (round 7, 2026-11-24): `remote_programs` counts the exec channels only, which cleanup
  ends; `remote_cleanup_now` names the `terminal-run` sessions it leaves
  (`Cleaned up devbox; 1 terminal goes on there (make)`), and `terminal_runs_on` takes an
  identity, matching a terminal's host by its known identity, else by host and the user it
  names. Test: `F::cleanup_names_the_terminals_it_leaves_running_and_asks_only_about_what_it_ends`.
  As found:
  `remote_programs` (`core/src/remote/mod.rs:728-737`) counts the `terminal-run` sessions
  on the host (`terminal_runs_on`, `core/src/terminal/remote.rs:1037-1050`) in R184's
  question, but `remote_cleanup_now` (`mod.rs:813-838`) only closes the connection; the
  sessions live in the host's terminal daemon, which outlives the relay, so after `yes`
  the `make` named in the question goes on. `terminal_runs_on` also matches by host name
  alone, so `root@devbox`'s terminals are counted in `me@devbox`'s question. Found by
  reading.
- **D72 (R194, R177; low). An IP address's first octet is taken as its host's short
  name.** Resolved (round 7, 2026-11-24): `same_host` (`core/src/terminal/remote.rs`)
  compares addresses (IPv4, IPv6 with or without brackets) whole, DNS names by their first
  labels, and an address never with a DNS name. Test:
  `core/src/terminal/remote.rs::tests::a_reported_host_is_the_terminals_own_by_name_or_whole_address`.
  As found: `remote_reported_dir`'s `short` (`core/src/terminal/remote.rs:220-223`) keeps
  the text before the first `.`: for a terminal on `10.0.0.5`, a shell on `10.0.0.6`
  reached by `ssh` from it that reports `file://10.0.0.6/srv` is taken as the terminal's
  own, and the terminal's directory becomes `/srv` on `10.0.0.5`. The same holds for DNS
  names sharing a first label (`web.a.example`, `web.b.example`). What runs from the
  terminal runs on the terminal's host, in a directory of that name: nothing reaches
  another machine. Found by reading.
- **D73 (R195, R187; low). A busy host puts off the look at dropped watches.** Resolved
  (round 7, 2026-11-24): `Connection::take_dropped` answers once the rate second is over or
  a second has passed since the first drop (`dropped_at`), whichever is first. Test:
  `H::tests::dropped_watches_are_looked_at_within_two_seconds_under_steady_events`.
  As found:
  `Connection::take_dropped` (`core/src/remote/hub.rs:1368-1386`) answers `None` while the
  current rate second is under a second old, and the editor tries again 100 ms later
  (`core/src/remote/mod.rs:583-587`). A host whose watched files change without pause (a
  build writing into a watched directory) starts a new second with the first event after
  each one ends, so the look waits for a poll to fall in the gap between seconds: buffers
  of that host show stale text for seconds or longer, and the editor wakes every 100 ms
  meanwhile. Found by reading.
- **D74 (R178, R137; low, a channel ended in ordinary use).** Resolved (2026-11-24): a request given up moves out of those in flight and into those given up under the lock `route` reads both under, so a late frame finds it in one of them (`FilesClient::give_up`, `Shared::route`, `terminal/src/ptyd/files_client.rs`). As found: `give_up` removed the request from `pending`, released the lock, then added it to `given_up`; `route` looked at `given_up` and then at `pending` under separate locks. A frame read between the two steps (the host's next `Chunk` of a read past its limit, or a late answer after a timeout) was in neither and taken as out of turn, which ended the files channel and failed every request in flight on it. `FC::tests::a_read_past_its_limit_is_given_up` failed 77 times in 100 under CPU load.

### Eighth pass (2026-11-24)

Found by reading the code that landed since the seventh pass (decision 0174, round 7).
None loses a file's contents or reaches another machine; D69's remainder can make a
program on a host act on part of what it was sent.

- **D69 (R191, R204) reopened in part (medium, a program acts on a prefix).** Round 7's
  fix keeps what the agent accepted and closes the input after it, then says so only to a
  later `process-send`: `ExecWriter::write` fails once it has seen `StdinStopped`
  (`terminal/src/ptyd/exec_client.rs:284-290`) and the process layer keeps that reason
  for the sends after it (`core/src/procs.rs:448-458`, `:537-544`); nothing tells the
  owner when the stop comes, and `process_close_input` (`core/src/procs.rs:570-577`) does
  not look at it. With one `process-send-region` of more than 16 MiB to a program that
  reads slowly (a REPL or `psql` on a host) followed by `process-send-eof`, the writer may
  pass every frame to the mux before `StdinStopped` comes back, so no write fails at all:
  the program sees its input end after the 16 MiB it was given (cut at a frame, mid line),
  acts on it, and nothing is said. R191's last sentence forbids that outcome; its "close
  the input and tell the editor" branch reaches it whenever no later send comes. The
  cited tests (`core/tests/process.rs::a_send_to_a_program_that_stopped_taking_its_input_fails_and_says_so`,
  `exec_client.rs::tests::a_program_that_stopped_taking_its_input_fails_the_next_write`)
  check only a send made after the stop. The fix R191 offers first (the agent stops
  reading the channel's `Stdin` frames so that the mux window holds the editor back, as a
  local pipe does) does not cut the input at all.
- **D75 (R206, R198; low).** `Agent::commit`'s `Absent` branch falls back to the
  look-then-rename on every `hard_link` error other than `AlreadyExists`
  (`terminal/src/ptyd/agent.rs:800-808`: `Err(_) => {}`), not only where the file system
  has no hard links; the rename can then replace a file another creator put at the name
  after the look. With R198's names (a time stamp and a counter) nothing else takes the
  name in practice. The comment there cites R193 for R198.
- **D76 (R205, R199; low, needs a process of the host racing edom).** `remote_write_file`
  looks at the name without following a link (`core/src/remote/ops.rs:226-240`) and then
  writes with `WriteMode::Target` (`:241-243`), whose `Agent::begin` resolves a link at the
  name and writes over what it leads to (`terminal/src/ptyd/agent.rs:709-713`). A link put
  at `rebase-merge/git-rebase-todo`, `EDOM_REBASE_TODO` or a workspace's `.gitignore`
  between the two requests (one round trip) is written through, to any file the host
  account can write. Here `write_in_repo` replaces such a link instead (vc R51). Only a
  process that can already write in the repository's git directory on the host can race
  it.

### Ninth pass (2026-11-24)

Rechecked: D75 holds (`terminal/src/ptyd/agent.rs:800-808`), D76 holds
(`core/src/remote/ops.rs:226-243`). The trust a remote program is checked against is the
owner's shared list (`Trust` is one `Arc`, `core/src/trust.rs:95-103`), so a trust revoked
after `RemoteRunner::new` is seen; a remote program's start fails closed when the host's
directory cannot be resolved (`core/src/remote/exec.rs:452-470`); the askpass socket
refuses a peer of another uid and a wrong token without asking anything
(`core/src/remote/askpass.rs:161-174`), and its secret prompt is owner-only
(`Prompt::secret`, `core/src/minibuffer.rs:369-374`).

- **D77 (R15, R207; low). Remote control's keys make an owner's connect.** Every key the
  session dispatches is marked the owner's (`lisp-host/src/session.rs:872`), a `keys`
  request's too (`:1159-1161`); `owner_key_effect` is what makes a connect an owner's
  (`core/src/remote/visit.rs:375`, `:886`, `core/src/remote/ops.rs:78`,
  `core/src/remote/dir.rs:319`, `:547`, `:710`). A client whose keys reach `find-file` of
  `/ssh:HOST:x` (after the owner's yes, remote-control R28) makes edom connect without
  `BatchMode` and put ssh's password or host-key question to the owner, for a host the
  client chose. Nothing reaches the client. Found by reading (remote-control D35).
- **D78 (R121 of remote-control, R128; medium).** Remote control's `open` of a remote name
  is not held (remote-control D34): `open_remote_file` makes it current, recent and the
  owner's at once.
- **D79 (security rules whose tests do not cross the boundary).** The boundaries here are
  the files and exec services over the mux (which `F`'s in-process host does cross), the
  askpass socket, and the Lisp host for a guarded package's request. Not crossed:
  - R115 (a guarded package on a host): `F::a_guarded_package_runs_nothing_on_a_host`
    calls `Editor::start_process` with a `Principal::lisp` it builds
    (`core/tests/remote_files.rs:2496-2498`), never a `process-start` or a file request
    from a runtime through the host, where the principal is decided.
  - R16 to R19 (the askpass socket and its owner-only prompt), R114 (a host makes nothing
    trusted), R116 (remote control's `open` never connects) and R207: untested at any
    level, so the attacker table's rows for another local user, a network attacker and
    remote control have no test at all.

### Resolution, ninth pass (round 9, 2026-11-24)

- **D77** Resolved: remote control's keys are not the owner's key (remote-control D35), so a
  connect they make is a background one.
- **D78** Resolved: remote control's `open` of a remote name is held (remote-control D34).
- **D79** Still open: R115's test builds the principal in the core; R16 to R19, R114 and R116
  have no test at any level.

### Tenth pass (2026-11-24)

Round 9's resolutions checked against the code. D77 holds: a key is the owner's only when
remote control is not being served (`lisp-host/src/session.rs:872-875`,
`core/src/editor.rs:2834-2836`), and `owner_key_effect` is still what makes a connect an
owner's; the test sends `keys` through the socket
(`tests/integration/tests/boundary.rs::a_remote_control_clients_keys_are_not_the_owners`)
but runs a native command that reports the mark, not a remote visit. D78 holds:
`open_remote_held` (`core/src/remote/visit.rs:325-338`) holds code before the visit and the
buffer it made, a remote directory as a local one (`remote_dired`, code held), and the
owner's act makes it a recent file (`core/src/remote_control.rs:1408-1412`); its test goes
through the socket (`core/tests/remote_files.rs::remote_controls_open_of_a_remote_file_is_held`).
D79 is still open. No new divergence: the files and exec services were not changed since
the ninth pass.

