# Remote files, à la TRAMP

Status: designed 2026-11-22; phase 1 (names, the shared connection, the files service,
remote buffers, directories, completion, the session, trust and grants with hosts) built the
same day (decision 0168), and phase 2 (the exec service, the choke point's remote runner,
vc, magit and majutsu, the pickers, `:!`, `terminal-run`, terminals in a remote directory)
too (decision 0170). Phase 3 (language servers, direnv, agda) is not. The normative rules are
[`spec/platform/remote-files.md`](../spec/platform/remote-files.md); the decision is 0167 in
[`decisions.md`](decisions.md). This document says what the owner gets, how it works, the
ways it could have been done, and why this one.

## What the owner gets

`C-x C-f /ssh:devbox:/home/me/repo/src/main.rs` opens a file on another machine as if it
were here. The buffer is an ordinary buffer: evil, undo, the one keymap, completion and
spell checking all work on it, locally and at local speed. Saving writes it on devbox,
atomically. `dired` in `/ssh:devbox:/home/me/repo/` lists that directory there. With that
buffer current, `magit-status` runs git on devbox, `SPC s p` searches the project with
devbox's `rg`, rust-analyzer runs on devbox and its diagnostics come back, `.envrc` is
loaded by devbox's direnv, and `M-x terminal` opens a terminal on devbox in that directory. The
mode line says `@devbox`, and says `connecting`, `unreachable` or `saving` when it is so.

What is different from TRAMP, as the owner will feel it:

- **Nothing waits.** Emacs freezes while TRAMP opens a connection, lists a directory over a
  slow link, or a save goes out; edom never does (invariant 5). A remote file opens at once
  as a buffer that says `reading devbox...` and fills when the text comes; a save says
  `Saving...` and you keep typing.
- **One login per host, shared with terminals.** The `ssh devbox edom-ptyd --mux` that
  remote terminals already use carries the files and the programs too. One password or
  key touch per host per run, however many buffers, terminals and git calls.
- **No shell parsing.** TRAMP drives a remote shell with `ls`, `stat` and `base64` and
  parses what they print, which breaks on odd prompts, shells and names. edom talks to its
  own agent (`edom-ptyd`, already installed for terminals) in binary frames.
- **Changes on the host are seen.** The agent watches the files edom has open, so a buffer
  reverts when someone edits it on devbox, without polling over the network.
- **A dropped link loses nothing.** A remote buffer's text is auto-saved locally before a
  save goes out; if the link drops mid-save, the file on devbox is either the old one or
  the new one (never half), and edom finds out which when it reconnects.
- **The same names.** `/ssh:user@host#port:/path`, multi-hop `/ssh:jump|ssh:devbox:/path`,
  `/-:host:/path` with `tramp-default-method`, `file-remote-p`, `default-directory` on a
  host, `tramp-cleanup-connection`: Emacs's documented interface.

What it does not do (at first): `sudo`/`su`/`doas` hops, `docker:` and other methods, hosts
without `edom-ptyd` (the SFTP fallback is a later phase), and Windows hosts.

## The shape

```text
 edom (Mac)                                              devbox
 ┌──────────────────────────────┐   one ssh per host    ┌──────────────────────────┐
 │ buffers, undo, keymaps, Lisp │                       │ edom-ptyd --mux (relay)   │
 │ remote::Connection(devbox) ──┼── mux 2 channels ─────┼─► "ptyd"  → edom-ptyd     │
 │   files channel   ───────────┼── stat/read/write ────┼─► "files" served by relay │
 │   exec channel per program ──┼── spawn/stdin/out ────┼─► "exec"  fork+exec       │
 │ auto-save, undo histories,   │                       │                           │
 │ trust, grants, session: here │                       │ the files, the programs   │
 └──────────────────────────────┘                       └──────────────────────────┘
```

The relay that `ssh HOST edom-ptyd --mux` runs today copies each channel to the host's
terminal daemon. Version 2 of the mux names a **service** in each channel's OPEN: `ptyd` (as
now), `files` (served by the relay itself: stat, read, write, list, watch) or `exec` (one
program, its streams and its exit). The relay already runs as the owner on the host, over
the owner's ssh, so it needs no token of its own for these: ssh's login is the door. File
and program services live in the relay, not the daemon: they last as long as the
connection, need no state on disk, and a program started for git or a language server ends
when the link does, as with TRAMP. Terminals keep living in the daemon, as now.

## File names

One syntax, Emacs's:

```text
/METHOD:[USER@]HOST[#PORT]:LOCALNAME
/METHOD:[USER@]HOST[#PORT]|METHOD:[USER@]HOST[#PORT]:LOCALNAME     multi-hop
/-:HOST:LOCALNAME                                                   tramp-default-method
/:/ssh:not-a-host                                                   a local name, quoted
```

- Methods: `ssh`; `scp`, `sftp`, `rsync`, `sshx` are accepted as names of the same thing
  (in edom the method chooses the login, not the copy program), and shown as written.
  Anything else is "Method M is not supported". `-` is `tramp-default-method` (`ssh`).
- Hops: every hop but the last becomes a jump host (`ssh -J`); the agent is needed only on
  the last. At most 4 hops.
- `LOCALNAME` is an absolute path on the host; empty or `~` is the remote home, `~/x` under
  it. `//` and `/~/` in a typed name drop everything before them, host included, as Emacs's
  `substitute-in-file-name` does: `/ssh:a:/x//etc` is the local `/etc` and `/ssh:a:/x/~/y`
  the local `~/y`, so a name can be typed over at the prompt. `/ssh:a:~/y` is `~/y` on a.
- Inside edom a file name is a value, `FileName::Local(path)` or `FileName::Remote(name)`,
  never a string that might be either. A name is parsed once, where it is typed, read from
  the session or given by a package, and printed in the canonical form
  `/ssh:USER@HOST[#PORT]:/path` wherever it is stored (the trust file, the session, recent
  files, auto-save names), with USER and PORT filled in from `ssh -G HOST` so that
  `/ssh:devbox:` and `/ssh:me@devbox:` are one host. Shown names leave out the default user
  and port.
- A package's API changes with it: `Ed::buffer_file` stays `Option<&Path>` and is `None` for a
  remote buffer, so a package not taught about hosts sees a remote buffer as one with no
  file, and does nothing to the wrong machine. `Ed::buffer_file_name` and
  `Ed::default_directory` return `FileName`; each caller decides what a remote one means
  (the publication-prep decision to break the API now).

## Alternatives

### (a) A file and process service in edom-ptyd's mux relay (recommended)

Over the ssh the terminals use; edom's own agent on the host; binary framing as the daemon's
wire protocol; flow control per channel as the mux has.

For: one login per host for everything; no parsing of shell output; atomic writes, content
hashes, watches and project-root searches done on the host in one round trip each; the
agent is already installed wherever remote terminals are used; the protocol is ours, so its
bounds are ours (the spec bounds every message). Programs on the host get proper pipes,
signals and exit codes.

Against: the agent must be on the host and of a version edom speaks; a second
implementation of stat/read/write semantics (small: the agent is a thin layer over POSIX).

### (b) SFTP, for hosts without edom-ptyd

`ssh -s sftp HOST` and a small SFTP version 3 client (with OpenSSH's `posix-rename`,
`fsync` and `statvfs` extensions). Every OpenSSH server has it.

For: works on any host with sshd; atomic save by write-temporary-then-`posix-rename`.
Against: files only (no programs: no git, rg, LSP, direnv there, unless each runs as its own
`ssh HOST CMD`, TRAMP's way, with a login per call or a ControlMaster), no watches (auto-revert
polls over the network), a hash means reading the whole file back, and a second login
alongside the terminals'.

Recommended as a later fallback for visiting, saving and dired only, chosen automatically
when the relay is missing or too old, with processes refused there ("devbox has no edom
agent: git does not run there"). Not first: the owner's hosts can run `edom-ptyd`.

### (c) TRAMP's shell method

A login shell on the host, driven by writing commands and parsing their output.

For: needs nothing on the host but a POSIX shell. Against: everything this design exists to
avoid: prompts and shell startup noise to detect, quoting of every name into shell words (a
whole class of injection bugs), output to parse per platform (`ls`, `stat` differ between
GNU and BSD), base64 for content, no flow control, slow round trips. Rejected.

### Also set aside

- **sshfs / macFUSE.** A kernel extension, blocking file calls the editor would make on its
  own thread, no programs on the host, and a mount that outlives edom. Rejected.
- **edom headless on the host** (VS Code's remote model: the whole extension host runs
  there). Splits the one tree, the one undo and the Lisp across machines; far larger than
  this. Rejected; the agent keeps only files and programs remote.
- **Files in the daemon instead of the relay.** Would let programs outlive the link, but
  gives the long-lived daemon a file service any local client of it could use and state to
  clean up; language servers and git do not need to outlive a link. Rejected for now.

## How the agent gets onto a host

Today the owner installs `edom-ptyd` on a host for remote terminals (from the same flake,
built for the host). That stays the way, and is all phase 1 needs.

When a host's relay does not answer or is too old, edom says so plainly: "devbox has no edom
agent (edom-ptyd): install edom-ptyd 0.N there, or set the remote command", or "devbox's
edom-ptyd speaks mux 1; files need mux 2: update it". Files are then unavailable on that host
until phase 4's SFTP fallback.

Offered installation (`remote-install-agent`) is a possible later command: after an owner-only
question naming the host, the binary, its version, its hash and the path, it copies a static
binary for the host's `uname -sm` to `~/.local/share/edom/bin/edom-ptyd-VERSION` over SFTP and
uses that path as the remote command for the host. It needs edom to carry Linux builds of
`edom-ptyd` (a static musl build in the flake), and is never done without the owner's yes.
This is the owner's call (below).

### Versions

Three versions are in play, each negotiated, never assumed:

1. **The mux**: the preamble `edom-ptyd mux 2\n`. A relay of mux 1 carries terminals only;
   edom keeps using it for them and says files need mux 2.
2. **The file service**: its hello carries the range edom speaks; the agent answers with
   the version in that range it chooses, or refuses naming its own range. Version 1 is all of
   this design; later versions add requests, never change old ones.
3. **The daemon protocol** (terminals): as now (spec/platform/terminals.md R119).

A versioned install path (`edom-ptyd-VERSION`) lets two edoms of different ages use one host.

## Which operations go remote

| Operation | Where | How |
|---|---|---|
| Visit | host | `read` (at most the visit size limit, 8 MiB), decoded here as a local file is |
| Save | host | `write`: a temporary file beside the target, synced, renamed over it, the directory synced; with the visited stamp as a precondition checked on the host, so "changed since visited" cannot race |
| Backups (`foo~`) | none | edom keeps no backup file of a visited file locally; remotely neither. The atomic write is the protection |
| Auto-save | here | `DATA/auto-save/#FLAT#` with FLAT made from the canonical remote name; written before each remote save too |
| Undo history | here | as for a local file, keyed by the canonical remote name |
| Auto-revert | host watches | the agent watches open files (inotify, kqueue, else its own polling) and says what changed; edom stats and reads as the watcher does locally. `auto-revert-remote-files` turns it off |
| Dired | host | `list` with each entry's metadata and owner names in one answer; copy, rename, delete, chmod, mkdir by the agent; between hosts, streamed through edom |
| Completion | host | `list` of the directory typed so far, asynchronously; host names from the history and `~/.ssh/config` |
| Recent files | here | canonical remote names in the local list; choosing one connects |
| Projects | host | `project-root`: the agent walks up looking for `.git`, `.jj`, `.project` in one round trip |
| Trust | here | per remote directory, keyed `/ssh:me@devbox:/repo`, same questions |

## Processes on the host

The process choke point (`ProcessAccess`) is the one place programs start; a command whose
directory is a remote name starts on that host through an `exec` channel, after the same
checks (principal's grant, the program in the feature's core list, `runs_code_from` the
remote directory trusted). The child's environment is the agent's (what sshd and the remote
login gave it), then the host's project environment (direnv there), then the command's own
variables. **The editor's own environment is never sent**: it holds local paths and maybe
secrets that are not the host's business. `PATH` on the host is the agent's, or what
`tramp-remote-path` says.

| Feature | What changes |
|---|---|
| vc, magit, majutsu | git and jj run on the host in the remote repository; their output's paths are the host's and are joined to the remote root. The process buffer, jobs and menus are unchanged |
| pickers (`rg --files`, search) | rg on the host; paths relative to the remote root; a host without rg is said ("rg is not installed on devbox") |
| envrc | direnv on the host for a trusted remote `.envrc`; its environment applies only to programs on that host under that directory |
| lsp | the server on the host over an `exec` channel; `file:///p` URIs are `/ssh:me@devbox:/p` both ways; a URI the host sends names a file on that host only |
| terminals | a terminal in a remote directory is a remote terminal (the daemon's session) started in that directory; OSC 7 from it names a directory on that host |
| evil `:!`, `terminal-run` | run on the host of the default directory |
| agda | the host's agda for a remote file (phase 3) |
| helia | local only: the owner's notes; refused for a remote root |
| jinx, the minibuffer, rendering, Lisp, undo | local, on the buffer's text |

There is no `compile` in edom yet; when it comes it starts through the choke point and so
runs on the host of its directory with no more work.

## Caching, latency, failure

- **Never on the editor's thread.** Every request runs on the connection's threads; the
  editor takes answers in its poll, as it takes remote terminals' (`remote_poll`). A visit
  makes the buffer at once, read-only and marked `reading`, and fills it.
- **Stat cache** per connection, for `remote-file-name-inhibit-cache` seconds (Emacs's name;
  default 10): what completion, dired's marks and the project search ask. edom's own
  writes, renames and removals invalidate their paths; a watch event invalidates its file;
  `revert-buffer` and `tramp-cleanup-connection` drop it.
- **States.** A connection is `connecting` (maybe asking a question), `ready`, `lost` (with
  why), `failed` (with why; asked again only after a second, or at once by the owner), or
  `no-agent`. A buffer of a host that is lost stays editable; reading it again, saving it and
  its programs wait for the connection or fail after `tramp-connection-timeout` (60 s).
- **Reconnect** is on demand: the next request starts a new ssh, quietly (batch mode) unless
  the owner's own command asked, then with ssh's questions (below). Watches are set again;
  buffers whose files changed meanwhile are looked at as the watcher would.
- **A save in flight when the link drops.** The text being saved was written to the local
  auto-save file first. If the drop came before the agent was told to commit, the host still
  has the old file and the buffer stays modified. If it came after, edom does not know: the
  buffer stays modified, the mode line says `save unconfirmed`, and on reconnect edom asks the
  agent for the file's hash: the text written means saved, anything else means still
  modified and "the save to devbox may not have happened". The buffer is never lost and never
  marked saved without proof.

## The session

Remote buffers are saved in the session by their canonical name, as local files are, and
restored **lazily**: each comes back at once as a buffer named after its file, holding
nothing, and is read when first shown. A start does not open an ssh to every host the last
session touched, and a host that is down costs nothing until its buffer is looked at; then
it says `devbox is unreachable: WHY` in the buffer and tries again on `revert-buffer`. The
host joins the remote hosts kept in the session (the terminals' list).

## Credentials

edom stores no password, passphrase or one-time code, and has no keys of its own. ssh uses
the owner's `~/.ssh/config`, keys and agent, and `ProxyJump`, as for any `ssh` they run.

ssh's questions (an unknown host key, a password, a passphrase, a one-time code) go to an
**owner-only prompt** through `SSH_ASKPASS`: edom runs ssh with `SSH_ASKPASS_REQUIRE=force`
and its own small helper (`edom-askpass`, a small binary in the bundle), which passes the question to the editor
over a private socket with a token and the answer back. A host key question shows the
fingerprint; a password is read as a secret (bullets, no history, nothing else sees it); a
keyboard-interactive question's text is chosen by the server and is shown cleaned,
prefixed `devbox asks:`. Only a connection the owner's own command opened may ask: one made
in the background (a session restore's look, a reconnect after a drop) runs in batch mode and
fails instead, so a question never appears out of nowhere.

ControlMaster: edom sets no `ControlMaster` options of its own (`tramp-use-ssh-controlmaster-options`
is off): one ssh per host already carries everything. When the owner's config has
`ControlMaster auto` and `ControlPersist`, edom's ssh uses their master and asks nothing.

## Trust

Trust is per remote directory with the host in its name, `/ssh:me@devbox:/repo`, by the same
rules and questions as local ("/ssh:devbox:~/repo is not trusted: jj and git would run what its
configuration names. Trust it?"). A remote root covers only paths on that host under it;
nothing on a host ever covers a local path, or a path on another host. Nothing a host
sends (a file, a resolved path, a terminal's OSC 7, a language server's URI, git's output)
makes edom trust anything, here or there. Resolving a remote path for trust asks the
agent; until it answers, the directory is not trusted (and the question waits).

A guarded package may open a remote file only with a `file` grant whose target is a remote
directory naming that host; a local grant never covers a remote file. Remote control may
open a remote file only on a host that is already connected.

## Phases

1. **Names and files over the mux** (largest: about 6,000 lines with tests). `FileName` through
   the core and the package API; parsing and printing; mux 2 services; the agent's file
   service; the connection (shared with terminals, askpass, states, reconnect);
   visit, save, revert, auto-save, auto-revert by watches, dired, completion, recent files,
   projects, lazy session restore, trust and grants with hosts.
2. **Programs on the host** (about 2,500 lines). The `exec` service and the choke point's
   remote runner; vc, magit, majutsu; rg pickers; `:!` and `terminal-run`; terminals in a
   remote directory.
3. **Language servers, direnv, Agda** (about 1,500 lines). URI translation both ways; envrc on
   the host; agda on the host.
4. **Later, if wanted.** SFTP fallback for files on hosts without the agent; offered agent
   installation; `sudo` and `doas` hops on the last host.
