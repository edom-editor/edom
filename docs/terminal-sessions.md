# Terminal sessions

A terminal's program runs in `edom-ptyd`, a small daemon beside edom, not in edom itself.
Quitting edom, or edom crashing, leaves the programs running with their screens and
scrollback; the next edom attaches to them again.
A terminal can also run on another machine, in that machine's `edom-ptyd`, reached through
ssh. The decisions and their reasons are TERM-0026 to TERM-0043 in
`docs/design/decisions/terminal.md`.

## What happens

- The first terminal edom opens starts the daemon if none runs. It lives in
  `~/Library/Application Support/edom/ptyd/` (a socket and a lock file) and exits by itself
  10 seconds after its last session ended and nobody is connected.
- Every terminal buffer is attached to one session. What the program writes goes to the
  daemon, which keeps the screen and scrollback, and from there to edom.
- Quitting edom detaches every terminal. A crash does the same.
- At the next start the saved session brings each terminal back attached to its session,
  with the screen and scrollback it has now, including what the program wrote while edom
  was away. A terminal whose session is gone gets a new shell in the same directory, as
  before. If the daemon has sessions no buffer shows, a message says so.
- A program that rang the bell or asked for a notification (OSC 9, OSC 777) while no edom
  was attached is shown as waiting for you when it is attached again (the mode line's
  `waiting`), as if it had just done so. A bell counts only from Claude Code and the other
  programs that read their own line, as when attached.
- The daemon decides a terminal's size: edom asks, and changes its own copy of the screen
  at the point in the output where the daemon says it changed the program's.

## On another machine

- `terminal-remote` (`SPC t r`) asks for a host, offering those you reached before and the
  `Host` names of `~/.ssh/config`, and opens a login shell there in `*terminal HOST*`. Its
  program lives in `edom-ptyd` on that host, so it outlives edom, a sleep of the laptop and
  a dropped connection.
- edom runs `/usr/bin/ssh HOST edom-ptyd --mux`, one per host, however many terminals are
  open there. Your ssh configuration applies (keys, the agent, `ProxyJump`,
  `ControlMaster`).
- ssh runs in batch mode: it never asks for a password, a passphrase or to accept a host
  key. A host that would ask fails at once, and its buffer says so. Run `ssh HOST` once in
  a terminal (to accept the host key), or `ssh-add` your key, and try again.
- While a remote terminal is being reached the mode line says `connecting`; when its
  connection is lost or its host cannot be reached it says `disconnected`, the screen stays
  as it was, and edom attaches it again by itself (at once, then after 1, 2, 4 ... 60
  seconds, two and a half minutes in all). `terminal-reconnect`, or a click on
  `disconnected`, tries again now. Keys typed meanwhile are dropped.
- The mode line shows the host in the `@host` pill.
- A saved session keeps a remote terminal by its host and session id. At the next start
  its buffer comes back at once and is attached when the host answers; until then it says
  why not.
- On disk edom keeps the list of hosts reached (in the session file) and, for each remote
  terminal, its host and session id. Nothing else about the other machines.

## Commands and keys

| Command | What it does |
|---|---|
| `terminal-sessions` | Pick a session no buffer shows, here or on a host connected or reached lately; then `attach` it in a new terminal buffer, or `kill` it |
| `terminal-detach` | Remove the terminal's buffer and leave its program running |
| `terminal-kill` | Kill the program and the buffer, without asking (`C-c C-q` in a terminal) |
| `terminal-remote` | A new shell on another machine |
| `terminal-rename` | Name the terminal `*NAME*`; the daemon keeps the name for lists and the next attach |
| `terminal-reconnect` | Attach a disconnected remote terminal again now |

Only `terminal-kill` has a key by default; run the others with `M-x`, or bind them in your
init file ([guide 2](guide/02-configuring.md#keys)).

`terminal-sessions` lists this machine's sessions at once and each host's as it answers:
`ID` for a session here, `ID@HOST` for one there, with its name, what runs, the directory,
the size, how long ago it last wrote, and `(waiting: ...)` or `(rang)` if it asked for you
while detached. A row `@HOST` says a host is still being asked, or why it cannot be
reached.

Closing a terminal buffer any other way (`kill-buffer`, `kill-current-buffer`) asks
`Terminal NAME: detach (keep it running) or kill?`. `detach` is offered first, so `RET`
detaches. A program that has already exited is not asked about.

## Settings

- `--no-ptyd`: programs run inside edom and end with it, as before. Benches, scripts and
  timed runs also run without the daemon unless given `--ptyd-dir DIR`.
- `--ptyd-dir DIR`: use another directory for the daemon.
- `--remote-ptyd COMMAND`: what runs on the other machine, `--mux` after it, as one string
  for the remote shell: `edom-ptyd` unless set, for example `~/.local/bin/edom-ptyd` when it
  is not on the `PATH` a non-interactive ssh gets.
- In the core: `Editor::set_ptyd`, `set_terminal_close_asks`, `set_terminal_close_default`,
  `set_terminal_remote_command`, `set_terminal_remote_ssh` (tests only: a stand-in for
  `/usr/bin/ssh`).

## Putting edom-ptyd on a Linux host

`edom-ptyd` is one binary of the `edom-terminal` crate; it links libghostty-vt statically.
The crate has Linux code for what the daemon needs (TERM-0039), but it has not been built
on Linux yet. On the host, with nix and a checkout of edom:

```sh
nix develop -c cargo build --release -p edom-terminal --bin edom-ptyd
mkdir -p ~/.local/bin && cp target/release/edom-ptyd ~/.local/bin/
~/.local/bin/edom-ptyd --version     # edom-ptyd 0.1.0 (protocol 2)
```

The binary built in the dev shell links against nix's glibc, so build it on the host
that runs it (or one with the same nix store). Then either put `~/.local/bin` on the
`PATH` that `ssh HOST command` gets (`~/.bashrc` for bash, `~/.zshenv` for zsh), or start
edom with `--remote-ptyd '~/.local/bin/edom-ptyd'`.

On the host the daemon lives in `~/.local/state/edom/ptyd/` (`$XDG_STATE_HOME` if set). It
is started by the first connection and exits 10 seconds after its last session ended. If
the host's systemd kills a user's processes when they log out (`KillUserProcesses=yes` in
`logind.conf`; most distributions leave it off), the sessions die when the last ssh goes;
`loginctl enable-linger` keeps them.

On a macOS host the same command builds it; its directory is the one above in
`~/Library`.

## What is not done

- Scrollback is kept in memory only. A reboot or a crash of the daemon loses the programs
  and their text.
- ssh's own prompts are not shown: batch mode only.
- `edom-ptyd` has not been built on Linux, and no real host has been reached: the tests
  run the relay on this machine behind a stand-in for ssh.
- Scrolled-back lines are drawn without their colours, for every terminal (the daemon
  keeps them; the buffer's mirror of the scrollback is text).
