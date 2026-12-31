# Terminals

Specification of edom's terminal buffers, the daemon of terminal sessions (`edom-ptyd`),
its wire protocol and multiplexer, remote terminals over ssh, and terminals in the saved
session. Written from the code as of 2026-11-21 (`core/src/terminal.rs`,
`core/src/terminal/sessions.rs`, `core/src/terminal/remote.rs`, `terminal/src/`,
`terminal/src/ptyd/`, `terminal/src/bin/edom-ptyd.rs`). Why it is so:
`docs/design/decisions/terminal.md` (TERM-0001 to TERM-0049) and SEC-0055, SEC-0083,
SEC-0101 in `docs/design/decisions/security.md`. Installing and using sessions:
`docs/terminal-sessions.md`.

## 1. Scope

In scope:

- The terminal state of one program (libghostty-vt behind `edom_terminal::Terminal`): what
  it is fed, what it answers, what the editor reads from it (cells, title, OSC 7, OSC 8,
  OSC 133, bells, desktop notifications).
- A terminal buffer in the editor: how it starts, who has the keyboard (insert and normal
  state), how keys, pastes, focus, size and the mouse wheel reach the program, the mirror
  of screen and scrollback into the tree, what happens at exit and on closing.
- `edom-ptyd`: its directory, lock, token and socket; its command line; protocol versions 1
  to 4; sessions, attach and detach; the `--stdio` and `--mux` relays and the multiplexed
  stream; remote hosts reached through `ssh HOST edom-ptyd --mux`; forgetting hosts.
- Terminals in the session file.

Not in scope:

- Running programs in general, the process choke point, `ProcessCommand`, pty spawning,
  the environment checks and `terminal-run`'s trust check: `spec/platform/processes.md`.
  This file says only what the terminal adds on top.
- Grants, trusted directories and the broker: `spec/security/grants-trust.md`,
  `spec/security/broker.md`.
- `edom-edit` and the editor server that `$EDITOR` in a terminal reaches:
  `spec/platform/remote-control.md`.
- Drawing the grid (the engine's grid pass, atlases, `GridSnapshot`): not specified here.
- Evil's operators in general; only what terminals change about them is listed.

## 2. Terms

- **Program**: the process a terminal runs on its pty (a login shell unless said).
- **Terminal state**: one `edom_terminal::Terminal`, a libghostty-vt terminal: both
  screens, the scrollback, the cursor, modes, palette, title, reported directory.
- **Session (crate)**: `edom_terminal::Session`, a terminal state with a reader thread that
  feeds it the program's output and a writer thread that writes the program's input.
- **Terminal buffer**: a buffer of the tree whose major mode is `vterm-mode`, backed by a
  session.
- **Mirror**: the terminal buffer's text: the scrollback lines, oldest first, then one line
  per screen row.
- **Has the keyboard**: the program of terminal buffer B has the keyboard when B is the
  current buffer, no minibuffer prompt is open, the program has not exited, and evil is in
  insert state (with evil off: `terminal-normal-state` was not run since the program last
  got the keyboard).
- **Escape programs**: the names of the core setting `terminal-escape-programs`
  (`TERMINAL_ESCAPE_PROGRAMS`; `Editor::terminal_escape_programs`), empty by default.
- **Foreground program**: the leader of the pty's foreground process group, named by the
  kernel's name of the process and the file name of its executable; a nix wrapper's
  `.NAME-unwrapped` and `.NAME-wrapped` count as `NAME`.
- **Daemon**: a running `edom-ptyd` serving one directory.
- **Daemon directory**: the directory of `ptyd.sock`, `ptyd.lock` and `ptyd.token`. By
  default `$HOME/Library/Application Support/edom/ptyd` on macOS; elsewhere
  `$XDG_STATE_HOME/edom/ptyd` when `$XDG_STATE_HOME` is absolute, else
  `$HOME/.local/state/edom/ptyd`. None when `$HOME` is unset or empty.
- **Private directory**: a directory (not a symbolic link, checked with `lstat`) owned by
  the process's real uid whose mode has no bit of `0o077` set.
- **Daemon session**: a program on a pty owned by the daemon, with the daemon's own
  terminal state, identified by an id `NONCE-N` (§4.11).
- **Attached**: a connection to the daemon that has been answered `Snapshot` for a session
  and is that session's client; a session has at most one.
- **Relay**: `edom-ptyd --stdio` or `edom-ptyd --mux`, which carries connections from its
  standard input and output to the daemon of its machine.
- **Remote terminal**: a terminal buffer whose session is in the daemon of another
  machine, reached through ssh.
- **Frame (wire)**: a 4-byte big-endian length L and L bytes of body.
- **Frame (mux)**: a 4-byte big-endian length L of the rest, then a kind byte, a 4-byte
  little-endian channel number and L - 5 bytes of payload.
- Sizes of terminals are in **cells** (columns, rows); lengths on the wire in **bytes**;
  scrollback in **lines** (rows of the library's scrollback) unless said. Times are the
  editor's monotonic clock unless said; session listing times are wall time, whole seconds
  since 1970-01-01 UTC.

## 3. Interface

### 3.1 Commands

Effect `external` unless marked `local`. Keys are the defaults of `install` in
`core/src/terminal.rs` (layer, key); the owner's configuration adds more
(`tests/example-config/src/lib.rs`: `C-c c`, `C-c n`, `C-c o`, `C-c b`, `C-c s`, `C-c v`,
`C-c k`, `C-c e`, `SPC t ...`), which are not defaults.

| Command | Keys by default | Contract |
|---|---|---|
| `terminal-pass-key` | every single key unbound in `terminal/insert` while the program has the keyboard | R20 |
| `terminal-escape` | `terminal/insert` `ESC` | R22 |
| `terminal-send-escape` | `terminal/insert` `C-c C-e` | sends ESC (R21) |
| `terminal-normal-escape` | `terminal/normal` `ESC` | R23 |
| `terminal-normal-state` (local) | `terminal/insert` `C-c C-n` | R24 |
| `terminal-previous-line`, `terminal-next-line` | `terminal/normal` `k`, `j` | R36 |
| `terminal-toggle-send-escape` (local) | `terminal/insert` and `terminal` `C-c C-r` | R22 |
| `terminal-insert`, `terminal-append`, `terminal-insert-line`, `terminal-append-line` | `terminal/normal` `i`, `a`, `I`, `A`; `terminal/emacs` `C-c C-k` for `terminal-insert` | R25 |
| `terminal-undo` | `terminal/normal` `u` | sends byte 0x1F |
| `terminal-send-ctrl-c` | `terminal/insert` and `terminal` `C-c C-c` | sends `C-c` encoded (R21) |
| `terminal-send-newline` | `terminal/insert` `S-RET`, `M-RET` | sends byte 0x0A |
| `terminal-paste` | `terminal/insert` `s-v`, `terminal/emacs` `C-y`; `terminal` `s-v` (`core/src/command_keys.rs`) | R27, then gives the keyboard |
| `terminal-paste-after`, `terminal-paste-before` | `terminal/normal` `p`, `P` | R27, stays in normal state |
| `terminal-interrupt` | `terminal` `C-c C-\` | SIGINT to the foreground process group |
| `terminal-previous-prompt`, `terminal-next-prompt` (local) | `terminal/normal` `C-p` `C-k` / `C-n` `C-j`; `terminal/emacs` `C-c C-p` / `C-c C-n` | R42 |
| `terminal-previous-marked-prompt`, `terminal-next-marked-prompt` (local) | `terminal/normal` and `terminal/visual` `[ [` / `] ]` | R42 |
| `terminal-yank-last-output` (local) | `terminal/normal` `g o`, `terminal` `C-c C-o` | R43 |
| `terminal-follow-link` | `terminal/normal` `g x`, `terminal/emacs` `C-c RET`; a click on a link | R40, R180 |
| `terminal-ret` | `terminal/normal` `RET` | R178 |
| `terminal` | none | the workspace's `*terminal*`, started if not running |
| `terminal-new` | `terminal/insert` and `terminal` `C-c C-t` | new terminal; prefix argument reads a name |
| `terminal-other` | `C-c C-f` (both layers) | next terminal of the workspace, else `terminal` |
| `terminal-project` | none | `*terminal LABEL*` at the project root |
| `terminal-run` | none | `spec/platform/processes.md` |
| `terminal-split-below`, `terminal-split-right` | `C-c C-s` `C-c "` / `C-c C-v` `C-c %` (both layers) | split, select, show the default terminal (a new one with a prefix argument) |
| `terminal-switch` | `C-c C-b` (both layers) | prompt over the workspace's terminals; an unknown name starts one |
| `terminal-kill` | `C-c C-q` (both layers) | R50 |
| `terminal-detach` | none | R51 |
| `terminal-sessions` | none | R110 |
| `terminal-remote` | none | R100 |
| `terminal-forget-host` (local) | none | R106 |
| `terminal-reconnect` | none | R104 |
| `terminal-rename` (local) | none | R113 |

`M-x` in `terminal/insert` runs `execute-extended-command`; `s-x` there runs `cut-selection`,
which has nothing to cut while the program has the keyboard and says so (an init file may
bind `s-x` there to `execute-extended-command`). The layers are
`terminal`, `terminal/normal`, `terminal/visual`, `terminal/emacs`, `terminal/insert`, all at
precedence `NODE_PRECEDENCE + 10`; `vterm-mode-map` is an alias of `terminal`.

### 3.2 Hooks and modes

- Major mode `vterm-mode` (mode name `Terminal`), derived from `fundamental-mode`, not from
  `special-mode`; `vterm-mode-hook` runs when a terminal buffer is made.
- `terminal-command-end-hook`, argument `buffer`: runs after the shell reported a command's
  end (OSC 133 `D`) in that buffer's update.

### 3.3 Settings (Rust API on `Editor`; Lisp setting names where given)

| Item | Type, default | Meaning |
|---|---|---|
| `set_terminal_shell` | string; the account's login shell (password database), else `$SHELL` | program of new local terminals |
| `set_terminal_colors` | `Colors`; `default_terminal_colors()` | R11 |
| `set_terminal_scrollback` | lines; `TERMINAL_SCROLLBACK_LINES` = 10,000 | R30, R31 |
| `set_terminal_escape_programs`, setting `terminal-escape-programs` | list of strings; `()` | R22, R23 |
| `set_terminal_kill_on_exit` | bool; true | R49 |
| `set_ptyd` | `Option<PtydConfig { dir, daemon }>`; `None` | R60 |
| `set_terminal_close_asks` | bool; false (the shell turns it on) | R52 |
| `set_terminal_close_default` | `TerminalClose::{Detach, Kill}`; `Kill` (the shell: `Detach`) | R52 |
| `set_terminal_remote_ssh` | path; `/usr/bin/ssh` | R98 |
| `set_terminal_remote_command` | string; `edom-ptyd` | R98 |
| `set_terminal_remote_history` | hosts | R105 |
| `set_terminal_size(buffer, cols, rows)` | cells | R33 |

`edom-shell` options: `--no-ptyd`, `--ptyd-dir DIR`, `--remote-ptyd COMMAND`.

### 3.4 Read API for front ends

`Editor::terminal_grid`, `terminal_generation`, `terminal_rows_changed_since`,
`terminal_cursor`, `terminal_modes`, `terminal_view`, `terminal_view_rows`,
`terminal_shows_buffer`, `terminal_wheel_view`, `terminal_wheel`, `terminal_title`,
`terminal_directory`, `terminal_remote_host`, `terminal_link_at`, `terminal_link_text_at`, `terminal_url_at`, `terminal_url_under`,
`terminal_position_at`,
`terminal_last_command`, `terminal_running_command`, `terminal_waiting`,
`terminal_link_state`, `terminal_foreground`, `terminal_exit`, `is_terminal`, `terminals`.
None of them waits on a thread, a lock held by a reader thread, or the network, except
`terminal_foreground` (R26).

### 3.5 `edom-ptyd`

```text
edom-ptyd [--dir DIR] [--idle-exit SECONDS]   serve
edom-ptyd [--dir DIR] --stdio                 relay one connection (R90)
edom-ptyd [--dir DIR] --mux                   relay many (R91)
edom-ptyd --version                           prints "edom-ptyd VERSION (protocol 3)"
```

Exit status: 0 after serving, after a relay ended, when another daemon holds the
directory, or for `--version`; 2 for a usage error or when there is neither `--dir` nor a
default directory; 1 for any other failure, with `edom-ptyd: DIR: ERROR` on standard
error.

### 3.6 Rust API of `edom_terminal::ptyd`

`Server::start(ServerOptions { dir, idle_exit, uid, shell })`, `Server::stop`, `wait`;
`Client::connect(dir)`, `Client::connect_or_start(dir, daemon, idle_exit)`,
`Client::remote(transport)`, `list`, `create`, `attach`, `kill`, `set_meta`,
`foreground(id, timeout)`, `shutdown`, `disconnect`, `disconnect_when_idle`, `version`,
`daemon_pid`; `start_daemon`; `write_token`, `read_token`, `private_dir`, `check_private`,
`default_dir`; `remote::valid_host`, `remote::ssh_args`; `wire::{Msg, Spec, SessionInfo,
PROTOCOL_VERSION = 4, TOKEN_VERSION = 3, SECRET_VERSION = 4, OLDEST_VERSION = 1, MAGIC = "EDPT",
FRAME_LIMIT = 1 MiB, SNAPSHOT_LIMIT = 512 MiB, OUTPUT_CHUNK = 64 KiB, META_LIMIT = 4096,
NOTICE_LIMIT = 512}`; `mux::{Mux, Pipe, relay, PREAMBLE, WINDOW = 1 MiB, CHUNK = 64 KiB}`.

## 4. Behaviour

Numbers R16 to R19 and R55 to R59 were never used; R117 to R122 (the client side, §4.12)
were numbered after the rest, and so was R123 (§4.14). R124 to R164 (§4.17 to §4.23) were
added on 2026-11-21 to bound every input, error path and race; several state what the code
does not do yet (Divergences D13 to D31).

### 4.1 Terminal state

- **R1** A terminal state MUST accept any bytes (`feed`); malformed input is ignored and
  never an error.
- **R2** Queries the program sends (cursor position, device attributes, OSC 4, 10 and 11
  colour queries, `CSI ? 996 n`, XTGETTCAP `TN`) MUST be answered through the reply
  queue (`take_replies`) and written to the program's input by the session's writer, in
  the order they arose. `CSI ? 996 n` MUST be answered dark or light by the luminance of
  the default background; XTGETTCAP `TN` with the terminfo name given (`xterm-256color`).
- **R3** A session started with `SessionOptions::answer` off (every session the editor
  attaches from a daemon) MUST NOT write replies: the daemon's terminal state answers.
- **R4** The title is the last OSC 0 or OSC 2 string (`Terminal::title`), empty if none;
  the reported directory is the last OSC 7 string, as sent (`Terminal::pwd`).
- **R5** Each cell MUST report whether it belongs to an OSC 8 hyperlink, and
  `Terminal::hyperlink(point)` MUST give the URI of that link.
- **R6** OSC 133 `A`, `B`, `C` (with the command line when sent) and `D` (with the exit
  code when sent) MUST be reported in order as `PromptStart`, `InputStart`,
  `OutputStart { command }`, `CommandEnd { exit_code }`; rows MUST carry their prompt mark
  (`None`, `Prompt`, `Continuation`); cells their semantic class (`Output`, `Input`,
  `Prompt`).
- **R7** BEL (0x07) MUST be reported as `Attention::Bell`; OSC 9 and OSC 777 desktop
  notifications as `Attention::Notification { title, body }` (title empty when the
  sequence has none).
- **R8** OSC 52 (clipboard read or write) MUST NOT reach the system clipboard, the kill
  ring or any buffer, and a clipboard read MUST NOT be answered: no clipboard callback is
  given to the library, and nothing is said (SEC-0114).
- **R9** A program's synchronized-output hold (mode 2026) MUST be honoured for at most
  `HOLD_LIMIT` = 1 s, after which the screen is shown anyway.
- **R10** A snapshot (`Terminal::snapshot`) and `Terminal::restore` of it MUST give a
  terminal state with the same screens, scrollback (with colours), cursor, modes,
  palette, title and directory.
- **R11** The default foreground, background, cursor colour and 16-colour palette MUST be
  the editor's (`set_terminal_colors`), with xterm's 6x6x6 cube and greys after them; they
  are given to the daemon's terminal state too (`Msg::Colors`).

### 4.2 Starting a local terminal

- **R12** A new terminal MUST run the terminal shell with argument `-l` in the directory
  given (else the current buffer's `default_directory`) on a pty of the selected window's
  size (columns clamped to 2..=65535, rows to 1..=65535; 80 by 24 when unknown), through
  the process choke point (`spec/platform/processes.md`). A refused start MUST make no
  buffer and fail with error kind `terminal-error`.
- **R13** The program's environment MUST have `TERM=xterm-256color`,
  `COLORTERM=truecolor`, `TERM_PROGRAM=edom`, `LANG` (the editor's own `LANG` when set and
  non-empty, else `en_US.UTF-8`) and `EDOM_TERMINAL=SERIAL`, where SERIAL is a number no
  other terminal of this editor was given; plus the editor server's variables when it runs
  (`spec/platform/remote-control.md`).
- **R14** The terminal shell MUST be allowed as a core program of the `terminal` grant
  before it is started (`spec/security/grants-trust.md`).
- **R15** The buffer MUST be named `*terminal*` (or the name given), made unique by
  appending `<2>`, `<3>`, ... ; it MUST be read-only to edits, in major mode `vterm-mode`,
  and, with evil on, in insert state.

### 4.3 Keys

- **R20** While the program has the keyboard, key lookup MUST consult only the layer
  `terminal/insert`; a single key unbound there MUST resolve to `terminal-pass-key`, and
  `describe-key` MUST name `terminal-pass-key` with layer `terminal/insert`.
  `terminal-pass-key` MUST give the key to an active input method first and send the
  program what it composes; otherwise send the key encoded (R21).
- **R21** A key MUST be encoded with libghostty's key encoder kept in step with the
  program's modes: legacy sequences, cursor key mode, modifyOtherKeys, and the Kitty
  keyboard flags the program pushed. Meta (Option) MUST be sent as Alt.
- **R22** `terminal-escape` MUST first end a sequence the input method is composing, and
  then do only that. Otherwise ESC MUST go to the program when the terminal's ESC mode is
  "program" (toggled by `terminal-toggle-send-escape`, per terminal, default "auto"), or
  when the mode is "auto", the program is on the alternate screen and the foreground
  program is not an escape program; in every other case it MUST leave insert state
  without sending anything.
- **R23** `terminal-normal-escape` MUST cancel a pending evil sequence; it MUST send ESC to
  the program only when no count was given, the program runs, and it is on the alternate
  screen or the foreground program is an escape program. At a shell prompt on the primary
  screen it MUST send nothing.
- **R24** Leaving insert state (`terminal-escape`, `terminal-normal-state`) MUST leave
  point on the last character before the cursor, as vim's normal state does.
- **R25** `i`, `a`, `I`, `A` in normal state MUST give the program the keyboard; when
  point is on the shell's input line the shell's cursor MUST first be moved to point,
  after point, the start of the input or the end of the input with arrow keys; elsewhere
  point MUST go to the program's cursor. The input starts after the cells the shell marked
  as prompt or input (OSC 133), else after a leading `> ` or `❯ `, else at the line's
  start; it ends before text after the cursor that is all faint, bright black or a palette
  grey (a suggestion).
- **R26** The foreground program MUST be asked at each ESC only (nothing polls). For a
  daemon session the editor's thread MUST wait at most `FOREGROUND_WAIT` = 100 ms for the
  answer and take none after it; for a remote session whose host is not connected it MUST
  NOT ask.
- **R27** A paste MUST go through libghostty's paste encoder, bracketed when the program
  set mode 2004. When the program has not set mode 2004 and the text contains LF, CR or
  ESC, the editor MUST ask `Paste N line(s) that the program would run as typed?` (N the
  number of lines, at least 1) and paste only on yes.
- **R28** When the current buffer becomes or stops being a terminal buffer, its program
  MUST be sent a focus report (`CSI I` or `CSI O`) if it set mode 1004; checked after every
  command.
- **R29** Any key, paste or byte sent to the program MUST end a scrolled-back peek (R36)
  and the terminal's waiting state (R45).

### 4.4 Scrollback and the mirror

- **R30** The terminal state MUST keep at most the configured scrollback lines and at most
  `DEFAULT_SCROLLBACK_BYTES` = 64 MiB of scrollback memory (the library rounds lines to
  pages).
- **R31** The mirror MUST hold, in order, the scrollback lines the session sent (at most
  the configured number; the oldest go first) and one line per screen row. A row's text
  MUST be its cells' text without trailing blanks, except that the row with the cursor
  keeps blanks up to the cursor's column.
- **R32** Mirror edits MUST NOT enter the undo log, MUST NOT be refused by the buffer's
  read-only flag, and MUST cost the rows that changed, not the scrollback: a resync that
  finds the editor's newest scrollback lines at the start of the library's scrollback
  MUST retract and add only the lines that differ (`history_retract`, `history_keep`); the
  whole scrollback is replaced only when nothing matches (`history_reset`).
- **R33** After every command each terminal shown in windows MUST be resized to the
  smallest window showing it (columns at least 2, rows at least 1), unless
  `set_terminal_size` gave a size since the window layout last changed; that size holds
  until the layout changes.
- **R34** While the program has the keyboard, point MUST follow the program's cursor. In
  normal and visual state new output MUST NOT move point.
- **R35** In normal and visual state, and after the program exited, windows MUST show the
  buffer (`terminal_shows_buffer`): rows of the screen in the program's colours,
  scrollback lines in the default colours, a block cursor at point.
- **R177** While the program has the keyboard, its cursor MUST be drawn as a bar (evil's
  insert state), except on the alternate screen when the program's last cursor-shape
  request (DECSCUSR, `CSI Ps SP q`) asked for a shape (Ps 1 to 6): that shape is drawn.
  A request for the default (Ps 0 or none), a full reset (RIS, `ESC c`), a soft reset
  (DECSTR, `CSI ! p`) and entering or leaving the alternate screen (private modes 1049,
  1047, 47) MUST forget an earlier request. The bytes are read as the program wrote them,
  a sequence split across writes included. So vim and neovim show their own shapes and a
  full-screen program that asks for none (Claude Code) shows the bar.

### 4.5 Mouse

- **R36** The wheel (`terminal_wheel`, `lines` signed, positive towards the end) MUST:
  (a) when the buffer is shown (R35) and the program is not on the alternate screen taking
  the mouse or alternate scroll, move the view through scrollback and screen, clamped to
  0..=scrollback length, moving point only as far as keeps it in view in its column;
  (b) when the program takes mouse events (tracking 1000, 1002 or 1003; not X10/9), write
  `min(|lines|, screen rows)` presses of button 64 (up) or 65 (down) at the cell under the
  pointer, in its format: SGR `CSI < B ; X ; Y M` (1006), SGR pixels (1016, pixel + 1),
  urxvt `CSI B+32 ; X ; Y M` (1015), UTF-8 (1005) or X10 `CSI M` with each value + 32,
  where X and Y are 1-based cells;
  (c) on the alternate screen otherwise, send that many Up or Down keys if mode 1007 is
  on (its default), else nothing;
  (d) on the primary screen otherwise, scroll a peek back through the scrollback, which
  ends when scrolled to the live screen or by R29.
  Normal-state `k` and `j` move through the buffer's rows. On the alternate screen any
  part of the motion beyond the first or last row uses the program's wheel protocol.
- **R37** Mouse buttons other than the wheel MUST NOT be sent to the program.

### 4.6 Titles, OSC 7, OSC 8, notifications

- **R38** A title change MUST rename the buffer to TITLE when BASE starts with
  `*terminal` and has no `: ` (a terminal edom named: `*terminal*`, a project's, a
  host's) and to `BASE: TITLE*` (BASE without its trailing `*`) otherwise (a name the
  owner gave it, `*terminal: NAME*` or `*NAME*`),
  made unique, where TITLE is the program's title cleaned by
  `unicode::shown_name` (no control or format characters, at most `TITLE_CHARS_MAX` = 200
  characters) and cut again to `TERMINAL_NAME_TITLE_CHARS` = 32 for the name (the title
  itself, which the switcher shows, keeps up to 200); an empty title gives back BASE.
- **R39** An OSC 7 report of at most 4096 bytes, of the form `file://HOST/PATH` or `/PATH`,
  MUST set the terminal's directory to PATH percent-decoded by bytes (an invalid `%`
  escape kept as it is; the result must be UTF-8, else ignored); it is the buffer's
  `default_directory` (a local path even when its text looks remote:
  [remote-files R161](remote-files.md#R161), D37). Other forms are ignored. HOST, when it is at most 253 characters of
  ASCII letters, digits, `-`, `.` and `_`, and is not `localhost` or this machine's name
  (compared case-insensitively by its first label), MUST become `terminal_remote_host`;
  when this machine's name is unknown no host is remote.
- **R40** `terminal-follow-link` MUST fail with `No link at point` when point is on no
  OSC 8 link and no URL (R179). Otherwise, when the link's URI is no URL (it is not
  guessed at as `browse-url`'s input is) or has a scheme other than `http`, `https` and
  `file`, it MUST fail and open nothing; when the link's URI parses to a `file:` URL, or the text the
  terminal shows for the link (the run of characters of that line with the same URI, joined
  to those of the rows above and below that go on with it when together they are the URI or
  its beginning)
  names a host (a URL with scheme http, https or ftp, or a word that reads as a host name)
  other than the URL's host (compared lower-case, without a trailing dot and a leading
  `www.`), it MUST ask `Open TARGET? WHY.` and open only on yes; else it MUST open the URI
  as `browse-url` does and say `Following TARGET`.
  Given a URI and the text shown for it as arguments, it MUST do the same with those, and
  MUST refuse a URI that is not `http` or `https` with a host.
- **R178** `terminal-ret` MUST open the link at point as R40 says when it is an OSC 8 link
  or a URL (R179) whose scheme is `http` or `https`. With no such link there (a link of
  another scheme included), with a count, or while an operator waits for its motion, it MUST
  do what `evil-ret` does. No output of a program opens anything by itself.
- **R179** The URL at a position is the text from `http://` or `https://` (in any case, not
  after a letter or digit) to the first blank, control character, `<`, `>`, `"`, a backquote,
  `{`, `}`, `|`, `\`, `^` or character beyond ASCII that is no letter or digit; to a closing
  `)` or `]` that nothing in the URL opened; or to a `'` when one stands before the URL;
  without any of `.,;:!?'*([` at its end. Rows that the terminal wrapped (soft wraps) MUST be
  read as one line, on the screen and in the scrollback. Rows that the program broke itself
  MUST be joined only when all of this holds: the URL reaches the end of its row's text; that
  end is at most `PROGRAM_MARGIN` = 8 columns from the terminal's right edge and the next row
  does not reach past it; every joined row but the last is one word and ends at the same
  column; the joined rows after the first start at one column, not right of the URL's start;
  the next row starts neither with a URL nor with a list's mark (a word with no letter or
  digit, or digits and `.` or `)`, with more after it); and the joined URL is wider than such
  a row, so that it had to be broken. A URL is followed over at most `URL_ROWS_MAX` = 32 rows
  each way. The rows around the position alone are read, when it is asked about.
- **R180** A click of the main button, with or without Command, on an OSC 8 link or URL that
  R178 would open MUST open it by `terminal-follow-link` when the button comes up, in any
  input state and whether or not the program takes the mouse (R37); it opens the address
  that was there at the press. When the pointer moved to another character meanwhile it MUST
  open nothing (the drag selects). The pointer MUST be a hand over such a link, except over
  an OSC 8 link in the scrollback. A click or drag in a terminal MUST be placed by the grid's
  cells and the lines its view shows.
- **R41** A link in a scrollback line MUST be looked up in the library's own scrollback,
  counting from its end.
- **R42** The prompt jumps MUST take a count (at least 1); the marked ones stop only at
  rows the shell marked as a prompt (OSC 133); the others also at lines starting with
  `> ` or `❯ `.
- **R43** `terminal-yank-last-output` MUST push to the kill ring the lines between the last
  two marked prompts, without the command line, further prompt rows and trailing blank
  lines (while a command runs: from its prompt to the end), and say `Copied N line(s) of
  output`; without OSC 133 marks it MUST fail with `No command output: the shell marks no
  prompts (OSC 133)`.
- **R44** `terminal_last_command` MUST give the command line (when sent) and exit code of
  the last `CommandEnd`; `terminal_running_command` the command line and start instant of
  the command running since the last `OutputStart`.
- **R45** A terminal MUST become waiting (`terminal_waiting`) when its program asks for a
  desktop notification, or rings the bell while an escape program is in the foreground;
  it stops waiting when a key is typed in it or anything is sent to it (R29).

### 4.7 Exit and closing

- **R46** When the program exits, `Process exited with code N` (or `Process was killed`
  for a signal) MUST be appended after a blank line, the mirror MUST stop, and the message
  `NAME: the program has exited` MUST be shown.
- **R47** Sending to an exited terminal MUST fail with `The terminal's program has
  exited`; to a buffer that is not a terminal, with `buffer ID is not a terminal`.
- **R48** Removing a terminal buffer by any command MUST stop its program, except as R51
  and R52 say for a daemon session.
- **R49** With kill-on-exit on (the default) and the terminal not started by
  `terminal-run`, a program that exits by itself MUST take its buffer with it as
  `kill-buffer` does; otherwise the buffer stays, and in insert state it goes to normal
  state.
- **R50** `terminal-kill` MUST remove the buffer and stop the program, daemon session
  included, without asking.
- **R51** `terminal-detach` MUST fail with `This terminal's program runs in edom: it
  cannot be detached` for a local terminal; for a daemon session it MUST remove the buffer
  and leave the program running, saying `NAME detached; terminal-sessions (SPC t a)
  attaches it again`.
- **R52** Closing a running daemon terminal's buffer otherwise MUST ask `Terminal NAME:
  detach (keep it running) or kill?` with `detach` and `kill` (the close default first)
  when close-asks is on, and do the close default when it is off; any other answer
  cancels with `Cancelled`.
- **R53** A detach MUST let the keys typed before it reach the daemon before the
  connection's `Detach` (`release_in_order`).
- **R54** Quitting or crashing the editor MUST leave every daemon session's program
  running.

### 4.8 The daemon: directory, lock, token, socket

- **R60** With `set_ptyd(Some(config))`, a new terminal MUST be created in the daemon of
  `config.dir`, started from `config.daemon` when none answers; if it cannot be reached,
  terminals MUST be local, the message `Terminal sessions are off (terminals end with
  edom): ERROR` shown once, and the daemon not tried again until `set_ptyd` is called.
  With `None` (the default) terminals MUST be local.
- **R61** `Server::start` MUST make the directory (and its missing parents) with mode
  0700 and refuse to serve unless it is private.
- **R62** The daemon MUST hold an exclusive non-blocking `flock` on `ptyd.lock` (mode 0600)
  for its life; when another holds it, start MUST fail with `StartError::Running` and the
  binary exit 0.
- **R63** Under the lock, the daemon MUST write a new token: 32 bytes from `/dev/urandom`
  as 64 lower-case hex characters, written to `ptyd.token.PID` created exclusively with
  mode 0600, synced, and renamed to `ptyd.token`.
- **R64** Under the lock, a socket file left at `ptyd.sock` MUST be removed and a Unix
  socket bound there that is 0600 from the moment it can be reached (bound in a fresh 0700
  directory beside it and renamed into place, `edom_terminal::bind_private_socket`).
  Nothing listens on a network.
- **R65** The daemon MUST write nothing else to disk: screens, scrollback and environments
  stay in memory and go with it.
- **R66** For each connection the daemon MUST ask the kernel for the peer's uid
  (`getpeereid` on macOS, `SO_PEERCRED` on Linux) and refuse any other uid than its own
  with `Refused("edom-ptyd talks only to its own user")` before reading anything.
- **R67** The daemon MUST refuse a connection beyond `CONNECTION_LIMIT` = 64 at once with
  `Refused("edom-ptyd has too many connections")`.
- **R68** The first frame MUST arrive within `HELLO_TIMEOUT` = 5 s and be a `Hello` with
  magic `EDPT`. A hello of a version in `TOKEN_VERSION..=PROTOCOL_VERSION` (3..=4) MUST
  carry the daemon's token, compared in time that depends only on the lengths; a wrong
  token MUST be refused with `Refused("edom-ptyd: the hello does not carry the daemon's
  token")`. A hello of any other version MUST be refused with `Refused("edom-ptyd speaks
  versions 3 to 4 of its protocol, not V")`. Anything else MUST be refused with
  `Refused("not a hello")`. A refusal is written with a 1 s write timeout and the
  connection closed.
- **R69** An accepted hello MUST be answered `Welcome { version, pid }` with the client's
  version and the daemon's process id; the rest of the connection is in that version.
- **R70** With no running session and no connection for the idle time (`--idle-exit`,
  default `IDLE_EXIT` = 10 s; a non-positive or non-finite value means never), checked
  every 50 ms, the daemon MUST stop (R72). A session that ended and was not seen does not
  keep it.
- **R71** `Shutdown` MUST be answered `Done` and then stop the daemon.
- **R72** Stopping MUST kill every session's program, remove the socket, wait up to 1 s
  for the programs to be reaped, drop every session and let go of the lock.

### 4.9 Wire protocol

- **R73** A wire frame's length MUST be 1 or more and at most the reader's limit
  (`FRAME_LIMIT` = 1 MiB, or `SNAPSHOT_LIMIT` = 512 MiB where a snapshot is read); a
  longer or zero length MUST be an error before the body is read. A stream that ends
  inside a frame MUST be an error; one that ends before a frame is a clean end.
- **R74** Bodies: the first byte is the message tag; numbers little-endian; strings and
  byte strings a u32 length and the bytes (strings UTF-8, else an error); lists a u32
  count and the items, the count refused when count x the smallest item (4 bytes for
  strings, 8 for environment pairs, 16 for session infos) exceeds the bytes left. An
  unknown tag, a short body, a body longer than its message, or an unknown signal number
  MUST be an error.
- **R75** Tags: client to daemon `Hello` 1 (magic, u16 version, and from version 3 the
  token string), `List` 2, `Create` 3, `Attach` 4 (id, u16 cols, u16 rows), `Kill` 5 (id),
  `Foreground` 6 (id), `SetMeta` 7 (id, meta), `Shutdown` 8; on an attached connection
  `Input` 16 (bytes), `Resize` 17 (u16 cols, u16 rows), `Signal` 18 (u8: 1 interrupt,
  2 terminate, 3 hangup, 4 kill), `Colors` 19 (19 RGB triples: foreground, background,
  cursor, 16 ANSI), `Terminate` 20, `Detach` 21; daemon to client `Welcome` 64 (u16
  version, u32 pid), `Refused` 65, `Error` 66 (message strings), `Done` 67, `Sessions` 68,
  `Created` 69 (id), `Names` 70 (strings), `Snapshot` 71 (info, bytes), `Output` 72
  (bytes), `Exited` 73 (code), `Detached` 74 (reason), from version 2 `Resized` 75
  (u16 cols, u16 rows), and from version 4 `Secret` 76 (u8: 0 or 1, else an error). An exit code is a u8 (0: none, a signal) and, when not 0, an i32.
- **R76** `Create`'s body: program, args, a u8 (0 none, else 1 and a string) directory, a
  u32 count of (name, value) environment pairs, u16 cols, u16 rows, u32 scrollback lines,
  terminfo name, a u8 (0 none, else 1 and the colours), meta.
- **R77** A session info: id, u32 pid, program, start directory, reported directory (OSC 7
  as sent, empty if none), title, u16 cols, u16 rows, u8 attached, u8 exited (0 running;
  else 1 and an exit code), meta, u64 started; from version 2 also u64 active (last
  output), u64 bell_at, u64 notice_at (0 when none), notice (at most 512 bytes, cut at a
  character). A session info MUST carry nothing of the program's environment.

### 4.10 Requests

- **R78** Requests on a connection MUST be answered one at a time, in order: `List` by
  `Sessions` (every session, ordered by id as strings); `Create` by `Created` or
  `Error`; `Kill`, `SetMeta` by `Done` or `Error`; `Foreground` by `Names` (the kernel's
  name of the foreground program and, when different, its executable's file name; empty
  when unknown) or `Error`; an id the daemon does not have by `Error("no session ID")`;
  `Input`, `Resize`, `Signal`, `Colors` by `Error("unexpected input outside an attached
  session")`, other messages by `Error("unexpected message")`.
- **R79** `SetMeta` with more than `META_LIMIT` = 4096 bytes MUST be answered
  `Error("too long")`; `Create` with such a meta `Error("the session's meta is too long")`.
- **R80** `Create` MUST be refused with `Error("edom-ptyd runs 64 sessions already")` when
  `SESSION_LIMIT` = 64 sessions are running.
- **R81** `Create` MUST start the program with exactly the spec's environment (the
  daemon's own is cleared), the spec's arguments, in the spec's directory (else the
  daemon's), on a pty of at least 1 by 1 cells; with a terminal state of
  max(scrollback lines, 1) lines and 64 MiB of scrollback, the spec's terminfo name and
  colours, and a 1 MiB limit on an unfinished escape sequence kept for snapshots.
- **R82** A `Create` with an empty program MUST start the daemon user's login shell
  (`ServerOptions::shell`, else the password database's, else `$SHELL`, used only when it
  starts with `/`, else `/bin/sh`) in `$HOME` unless the spec names a directory, with the
  daemon's `HOME`, `PATH`, `TMPDIR`, `USER`, `LOGNAME`, `SHELL`, `LANG`, then
  `SHELL=SHELL-PATH`, then the spec's variables over them.
- **R83** Session ids MUST be `NONCE-N`, NONCE the hex of (start time in seconds & 0xffffff)
  followed by the hex of (pid & 0xffff), N counting from 1 in this daemon.
- **R84** `Kill` MUST mark the session killed and kill its program; a killed session is
  forgotten as soon as its program has ended. A program that ends while a client is
  attached MUST end its session (the client is sent `Exited`); one that ends while nobody
  is attached and was not killed MUST leave its session, with its last screen and exit
  status, until a client attaches or kills it.
- **R85** While nobody is attached the daemon MUST keep, per session, the wall time of the
  first bell and of the first desktop notification since a client last attached, and the
  last notification's text (`TITLE: BODY`, or the one that is not empty), at most 512
  bytes; an attach clears them after its snapshot is sent.

### 4.11 Attach and the stream

- **R86** `Attach { id, cols, rows }` MUST make the connection the session's client. A
  client attached before MUST first be sent `Detached("another client attached")` and let
  go. When cols and rows are both non-zero the session MUST be resized first (R88). Then
  `Snapshot { info with attached = true, terminal state bytes }`; if the session's program
  has ended, `Exited` follows, the session is forgotten and the connection ends. A
  snapshot that cannot be taken MUST be answered `Error("cannot take the screen of ID:
  ERROR")`.
- **R87** After the snapshot every byte the program writes MUST follow as `Output` frames
  of at most 64 KiB, with nothing lost or doubled between the snapshot and the first
  `Output`; at the program's end `Exited { code }`, after which the connection ends.
- **R88** `Resize` MUST be applied by the daemon under the session's lock (sizes at least
  1 by 1; ignored when unchanged or after the program ended): terminal state, then pty,
  then, to a client of version 2 or later, `Resized { cols, rows }` at that point of the
  stream. A client of version 2 or later MUST resize its own terminal state when it reads
  `Resized` and not before; a client of version 1 resizes at once.
- **R89** On an attached connection `Input` MUST be written to the pty in order; `Signal`
  MUST send the signal to the pty's foreground; `Terminate` MUST kill the program as
  `Kill` does; `Colors` MUST set the daemon terminal state's colours; `Detach`, the end of
  the stream or a broken stream MUST let go of the session while the program goes on.
  Other messages are ignored. A client that takes no output for `CLIENT_WRITE_TIMEOUT` =
  5 s MUST be let go; the program goes on.

### 4.12 Client side

- **R117** `Client::connect` MUST refuse a directory that is not private, a socket path
  that is not a socket owned by this uid (checked with `lstat`), and a peer whose uid is
  not this uid.
- **R118** For each new connection to a local daemon the client MUST read the token again;
  `read_token` MUST refuse a token file that is not a regular file of this uid with no
  `0o077` mode bit (`... is not private (not a private file of this user)`); a missing
  token file is sent as an empty token.
- **R119** The client MUST say hello in the newest version it last spoke (initially 4). On
  `Refused` whose message contains `version`, or, for a hello of version 3 or later, whose
  message contains `not a hello`, it MUST open a new connection one version lower, down
  to `OLDEST_VERSION` = 1, and keep the version it is welcomed in. Any other refusal is an
  error of kind `ConnectionRefused` with the daemon's message.
- **R120** `Client::create` with an empty program to a daemon of version 1 MUST fail with
  `edom-ptyd there is too old to start a login shell (protocol 1)`.
- **R121** A request MUST wait for its answer at most `REQUEST_TIMEOUT` = 5 s (local) or
  `REMOTE_REQUEST_TIMEOUT` = 15 s (remote); a snapshot at most `SNAPSHOT_TIMEOUT` = 30 s. A
  request that fails MUST close the request connection, so that a late answer is not
  taken for the next one's.
- **R122** `connect_or_start` MUST start the daemon when the socket is missing or refuses,
  then retry every 10 ms for up to `START_TIMEOUT` = 5 s. `start_daemon` MUST run
  `DAEMON --dir DIR [--idle-exit SECONDS]` with standard streams on `/dev/null`, the
  environment cleared to `HOME`, `PATH`, `TMPDIR`, `USER`, `LOGNAME`, `SHELL`, `LANG`, the
  working directory `/`, as a new session leader with no controlling terminal, reaped by a
  thread while the caller lives.

### 4.13 Relays

- **R90** `edom-ptyd --stdio` MUST make sure a daemon runs in its directory (starting one),
  open a connection of its own to the socket, read the token of its directory, and replace
  the token of a first frame that is a `Hello` of version 3 or later with it; any other
  first frame goes on unchanged. It then MUST copy bytes both ways in chunks of up to
  64 KiB until either side ends.
- **R91** `edom-ptyd --mux` MUST make sure a daemon runs, write the preamble
  `edom-ptyd mux 2\n` ([remote-files](remote-files.md#R28); the editor takes `mux 1` too),
  serve a channel whose OPEN names the `files` service itself
  ([remote-files R31](remote-files.md#R31)), close one naming another service but `ptyd` with
  `unknown service NAME`, and for every other channel the other side opens connect to its
  machine's socket (starting the daemon again if it went), read the token, put it in the
  channel's hello as R90 does, and copy bytes both ways; a channel whose daemon
  connection cannot be made MUST be closed with the reason `edom-ptyd on DIR: ERROR`.
  When its input ends it MUST wait up to 5 s for every channel's bytes to reach the daemon
  before it exits.
- **R92** Mux frames: kinds OPEN 1 (editor to relay only; in mux 2 its payload is the
  service, empty or `ptyd` for a daemon connection, [remote-files
  R29](remote-files.md#R29)), DATA 2, CLOSE 3 (optional reason, UTF-8, lossy), CREDIT 4 (u32
  little-endian bytes); the length MUST be 5..=65552 bytes, else the stream is broken. DATA
  payloads are at most `CHUNK` = 64 KiB.
- **R93** Each side MAY send `WINDOW` = 1 MiB on a channel before the other reports with
  CREDIT that it read them; credit MUST be capped at the window. A side that receives more
  unread DATA on a channel than the window, an OPEN where it does not accept them, an OPEN
  of a channel already open, or an unknown kind MUST end the whole stream.
- **R94** The editor's end MUST skip up to `PREAMBLE_SCAN` = 64 KiB of bytes before the
  preamble (what a remote shell's startup files print); a stream that ends first MUST fail
  with `edom-ptyd did not answer (is it installed there?)`, replaced by the last
  non-empty line ssh wrote to standard error when there is one; more noise MUST fail with
  `edom-ptyd did not answer as expected (something printed a lot first)`. The preamble
  MUST arrive within `CONNECT_TIMEOUT` = 20 s.
- **R95** Channels MUST be numbered by the editor and never reused. A CLOSE ends a channel
  in both directions; the end of the stream ends every channel and says why (with the
  last line of ssh's standard error appended when there is one).

### 4.14 Remote hosts

- **R96** A host MUST be refused (`Not a host name: "HOST"`) unless it is 1 to 255 bytes of
  ASCII letters, digits and `.-_@:%[]` and does not start with `-`. The host is trimmed of
  surrounding white space first.
- **R97** One `Client` per host MUST carry every request and session to that host over the
  host's one connection, which carries its remote files too ([remote-files
  R20](remote-files.md#R20)): `SSH -T -e none -o ConnectTimeout=10 -o ServerAliveInterval=15
  -o ServerAliveCountMax=3 -o BatchMode=yes -l USER -- HOST 'REMOTE-COMMAND --mux'` as
  [remote-files R13](remote-files.md#R13) says (USER from `ssh -G`), run through the process
  choke point as principal `Core("remote")`, with no shell, in the home directory; the ssh
  program is allowed as a core program of the `remote` grant. A terminal's connect is a
  background one: batch mode. A host text that is no hop of a remote file name keeps an ssh
  of its own, as before.
  The transport MUST be opened the first time a request needs it and again when it went;
  after a failure, requests within `RETRY_FLOOR` = 1 s MUST fail at once with the same
  reason.
- **R98** SSH MUST be `/usr/bin/ssh` unless set (never one found on `PATH`); REMOTE-COMMAND
  MUST be `edom-ptyd` unless set. Changing either MUST drop the hosts' clients.
- **R99** Closing a transport MUST end ssh's standard input and kill ssh if it has not
  exited `SSH_GRACE` = 2 s later. When the last terminal on a host goes, its transport MUST
  be closed once only the request connection is left on it.
- **R100** `terminal-remote` MUST read a host, offering the hosts reached before (most
  recent first) and the `Host` names (without `*`, `?` or `!` patterns) of `~/.ssh/config`
  and the files it `Include`s (at most 4 levels deep, each read up to 1 MiB, globs in the
  last component, relative names under `~/.ssh`), and open a buffer `*terminal HOST*`
  (the host's part after `@`) at once. The remote spec MUST have an empty program,
  arguments `-l`, no directory and only `TERM`, `COLORTERM`, `TERM_PROGRAM` and `LANG`:
  no `EDOM_TERMINAL` and no editor server variables.
- **R101** Nothing that talks to another machine MUST run on the editor's thread except
  the foreground question of R26: creating, attaching, listing, killing and renaming run
  on threads whose answers the editor takes in its poll.
- **R102** Until a remote session is attached, and while its connection is lost, its
  buffer MUST show a placeholder screen and `terminal_link_state` MUST be `Connecting` or
  `Disconnected(WHY)`.
- **R103** A lost connection of an attached remote terminal MUST say `NAME: the connection
  to HOST was lost; reconnecting` and attach again at once, then after 1, 2, 4, 8, 16, 30,
  30 and 60 s, then give up; a session the daemon reports gone (`no session ...`) MUST end
  the terminal. A session another client took MUST NOT be attached again.
- **R104** `terminal-reconnect` MUST fail with `Not a terminal on another machine` for a
  local terminal; say `Connected to HOST` when connected; fail with `Its shell on HOST was
  never started: terminal-remote starts one` when it has no session id; else attach again
  with backoff.
- **R105** The host history MUST keep only valid hosts, most recent first, without
  duplicates, at most `HOST_HISTORY` = 20; reaching a host moves it first.
- **R106** `terminal-forget-host` MUST fail with `edom remembers no host` when the history
  is empty (no argument) and with `HOST is not a host edom remembers` for a host neither
  in the history nor connected; else it MUST drop the host from the history (and so from
  the next saved session), close its client unless a terminal buffer uses it, say `Forgot
  HOST`, and kill none of its sessions. Choosing a host's own line in `terminal-sessions`
  MUST ask `forget` or `keep`.

- **R123** A session that `terminal-remote` created for a buffer that went (or whose attempt
  another replaced) before it was attached MUST be killed in the remote daemon, off the
  editor's thread, whatever the close default: nobody has seen its shell and nothing would
  attach it. A session that already existed (an attach) is only let go.

### 4.15 The editor and daemon sessions

- **R107** A daemon terminal MUST be created with the command built and checked exactly as
  a local pty's (`ProcessAccess::prepare_pty`), then sent with the editor's whole
  environment (its UTF-8 variables) minus the command's unset names plus its variables,
  the meta `serial SERIAL\nbase BASE`, and attached at once; if the attach fails the
  session MUST be killed.
- **R108** When the editor first reaches a daemon, its next serial MUST be past every
  serial in that daemon's session metas.
- **R109** A local daemon connection lost without the program's exit MUST be attached again
  once; if that fails the terminal is treated as exited without a code. When another
  client took the session, `[Attached by another client]` MUST be appended after a blank
  line and `NAME: attached by another client` said, and it MUST NOT be attached again.
- **R110** `terminal-sessions` MUST list this machine's sessions no buffer shows and those
  of every connected host and of the first `LISTED_HOSTS` = 8 of the history, as their
  answers come (`ID@HOST`; `unreachable: WHY` for a host that cannot be reached); each
  line: the base name when not `*terminal*`, the title (else the program's file name), the
  reported directory (else the start directory), `COLSxROWS`, `active T ago`, `(waiting:
  NOTICE)` or `(rang)`, and `(exited with code N)`, `(killed)` or `(attached elsewhere)`.
  The base name, title, program, directory and notice MUST be shown as SEC-0101 cleans a
  name (`shown_name`: no format characters, control characters as spaces, at most 200
  characters): a daemon, a remote host's among them, sends them.
  Choosing one MUST ask `attach` or `kill`.
- **R111** Attaching MUST name the buffer by the given name, else the meta's `base`
  cleaned as R110 says (`meta_base`; an empty one counts as none), else `*terminal*`; so
  MUST a reconnect and a restore that names a terminal by its session's base; its directory is the reported one, else the saved one, else the start
  directory; a bell or notification kept while detached MUST make it wait (R45) as if it
  had just come, a bell only when an escape program is in the foreground.
- **R112** After a session is restored, when the daemon has sessions no buffer shows, the
  editor MUST say `N terminal session(s) run without a buffer: terminal-sessions (SPC t a)
  lists them`.
- **R113** `terminal-rename` MUST name the buffer `*NAME*` (with the title after it, R38)
  and store the name as the meta's base in the daemon (on a thread for a remote one); a
  listing of that host shows the name sent until the host's listing has it.

### 4.16 Terminals in the session file

- **R114** A terminal buffer MUST be saved as a `buffer` entry with `(terminal "DIR")`
  (its directory, R39, when it is UTF-8), and, for a daemon session, `(ptyd "ID")`, and,
  for a remote one, `(host "HOST")`; the hosts reached as `(remote-hosts "H1" ...)`.
- **R115** On restore the saved name MUST be cut at its first `: ` (a name with no `: `
  stays whole) to give the base. A buffer with `ptyd` and `host` MUST come back at once as
  a remote terminal attached with backoff (R102, R103). A buffer with `ptyd` alone MUST be
  attached to that session when the daemon has it running and not attached, named by the
  session's meta base; otherwise, and without `ptyd`, a new shell MUST start in DIR at 80
  by 24 cells under the base, without its old contents.
- **R116** A build that reads a buffer entry of a kind it does not know (no `file`,
  `page`, `text`, `too-large`, `directory` or `terminal`) MUST leave that buffer out.

### 4.17 Bounds on what reaches the daemon and the editor

- **R124** Before an accepted hello the daemon MUST read at most one frame of at most
  `FRAME_LIMIT` bytes, and MUST end the connection when that whole frame has not arrived
  `HELLO_TIMEOUT` = 5 s after `accept`: a deadline over the frame, not a timeout per read,
  so that a peer sending one byte every few seconds cannot hold a connection slot
  without the token.
- **R125** A hello's token MUST match only when it has exactly the daemon token's 64 bytes
  and every byte is equal; the comparison MUST take time that depends only on the two
  lengths (R68). A token of another length is a wrong token.
- **R126** A refused connection (R66, R67, R68) MUST leave no state in the daemon (no
  session, no count after the refusal) and cost at most the refusal's 1 s write timeout.
- **R127** After its hello a request connection MAY stay idle with no read timeout; it
  counts towards `CONNECTION_LIMIT` (R67) until it closes. That limit is the only bound on
  idle connections of a peer that holds the token.
- **R128** Bytes taken for a session's program and not yet written to its pty (a client's
  `Input`, the terminal's replies, R2) MUST be at most `INPUT_QUEUE_LIMIT` = 4 MiB per
  session, in the daemon and in the editor's own sessions alike. Past it: replies MUST be
  dropped (the reader never waits on the writer); the daemon MUST stop reading that
  attached client until the queue is below the limit; the editor MUST fail the send with
  `terminal-error` `NAME is not reading its input` and MUST NOT block its thread. A
  program that never reads its input then costs at most the limit.
- **R129** Besides at most `SESSION_LIMIT` = 64 running sessions (R80) the daemon MUST keep
  at most `ENDED_KEPT` = 16 ended sessions nobody has seen (R84); when another ends, the
  one that ended first MUST be forgotten.
- **R130** Every frame the daemon writes MUST be within its reader's limit (R73). To keep a
  `Sessions` answer of 80 sessions under `FRAME_LIMIT`: `Create` MUST be refused with
  `Error("the program's path is too long")` for a program of more than 1024 bytes and
  `Error("the directory is too long")` for a directory of more than 1024 bytes; the daemon
  MUST keep at most 1024 bytes of a title and 4096 bytes of a reported directory in a
  session's summary (cut at a character boundary); metas are at most 4096 bytes (R79),
  notices 512 (R85).
- **R131** A reader of wire or mux frames MUST NOT allocate for a frame more than 1 MiB
  beyond the bytes of it that have arrived: a peer that sends a snapshot's length and
  nothing else costs at most 1 MiB, not `SNAPSHOT_LIMIT`.
- **R132** A snapshot's bytes MUST reach nothing but `Terminal::restore`. A restore that
  fails MUST fail the attach with `cannot restore ID: ERROR`: no buffer is made for a new
  attach, and a reconnect stays `Disconnected(WHY)` (R102).
- **R133** A session id a daemon sends (`Created`, a session info) MUST be 1 to 64 bytes of
  ASCII hex digits and `-`; another MUST be an error (`edom-ptyd: not a session id`) and
  MUST NOT be shown, saved in the session file or sent back.
- **R134** Text a daemon, a relay or ssh sends that edom shows (`Error`, `Refused` and
  `Detached` messages, a channel's CLOSE reason, ssh's last line of standard error) MUST be
  cleaned as `shown_name` cleans a name (SEC-0101), at most 200 characters, wherever it is
  shown: messages, the lines a remote terminal's buffer says (R102, R103), and
  `terminal-sessions` (`unreachable: WHY`).
- **R135** Of ssh's standard error the editor MUST keep only the last 4096 bytes and use
  only its last non-empty line (R94, R95).
- **R136** A mux receiver MUST accept a DATA payload up to the frame's maximum (65,547
  bytes); MUST drop DATA, CREDIT and CLOSE for a channel that is not open, or closed on its
  side, without ending the stream; MUST count a CREDIT payload shorter than 4 bytes as 0;
  MUST read a CLOSE reason as lossy UTF-8. What ends the stream is only R92's length and
  R93's violations.
- **R137** Each channel a relay accepts MUST cost one connection to its daemon, held to
  R66 to R68 and `CONNECTION_LIMIT` there; a channel the daemon refuses carries the
  daemon's `Refused` frame back and ends.

### 4.18 The daemon's files and socket: checks and their use

- **R138** `read_token` MUST open `ptyd.token` without following a link (`O_NOFOLLOW`),
  check the open file itself (`fstat`: a regular file of this uid with no `0o077` bit),
  and read at most 4096 bytes from that descriptor; a longer file MUST be refused as not
  private. There is then no window between the check and the read.
- **R139** A token MUST be sent only on a connection whose socket file and peer were
  checked as R117 says. That holds for the client and for both relays (R90, R91), which
  connect to their machine's socket themselves.
- **R140** The daemon directory's parents MUST each be owned by this uid or by root and
  writable by nobody else, or by others only with the sticky bit; otherwise the directory
  is not private (`DIR is not private (a parent others may change)`), checked by the daemon
  (R61) and the client (R117). A directory another user can rename away is not private.
- **R141** A socket path longer than the system's limit (103 bytes on macOS) MUST make the
  daemon's start and the client's connect fail with the system's error; no other path is
  used instead. The temporary path the socket is bound at (R142), which can be a few bytes
  longer than `DIR/ptyd.sock`, is held to the same limit and fails the same way.
- **R142** The socket MUST be bound at `DIR/.bPID-N/s` in a directory made with mode 0700
  by exclusive creation (up to 16 names tried, else `cannot make a private directory to
  bind the socket in`), set to 0600, renamed to its path, and the directory removed; so
  the socket is never reachable at a mode other than 0600 (SEC-0097).
- **R143** A daemon that stops and a client that starts one MUST NOT leave the client
  without a daemon: a connection that is refused, or that ends before `Welcome`, while
  the daemon stops MUST count for `connect_or_start` as no daemon (start one and retry
  until `START_TIMEOUT`); and a daemon started while the stopping one still holds the lock
  MUST wait for the lock for up to `START_TIMEOUT` before it exits with `Running`.

### 4.19 A daemon session's states

- **R144** A daemon session MUST be in one of: *detached* (running, no client), *attached*
  (running, one client), *ended* (the program was reaped, nobody has seen it, not
  killed), *gone* (forgotten). Its transitions are only these: `Create` gives detached;
  `Attach` of a running session gives attached (a previous client first sent `Detached`);
  `Detach`, the client's end of stream, a broken stream or `CLIENT_WRITE_TIMEOUT` give
  detached; the program's end gives gone when a client was attached (it is sent `Exited`)
  or the session was killed, else ended; `Attach` of an ended session sends `Snapshot`,
  `Exited` and gives gone; `Kill` of an ended session gives gone; the daemon's stop gives
  gone for all; R129 gives gone to the ended session that ended first.
- **R145** The daemon MUST NOT signal a session's program or process group once the
  program has been reaped: a process id and group id may then name another process of the
  user. `Kill` or a stop of an ended session MUST only forget it.
- **R146** A `Kill` that comes while the program ends MUST still make the session gone,
  whichever of the two is seen first.
- **R147** `Kill`, `Terminate` and a stop MUST send `SIGHUP` to the program's process group
  and `SIGKILL` to the program, as closing a terminal does; programs of that group that
  ignore `SIGHUP`, and other groups the shell started, are not stopped.
- **R148** A `Create` that fails after its program started (a thread that cannot be
  started) MUST kill the program and forget the session before it answers `Error`.
- **R149** `Signal` MUST reach the pty's foreground process group (`tcgetpgrp`), or the
  program's own group when there is none, and no other session's.

### 4.20 What a program's output may cause

- **R150** Bytes a program writes MUST NOT write the clipboard or the kill ring (R8), write
  a file, start a program, open a buffer, page or file, send bytes to another terminal,
  change a setting, or grant or trust anything. They MAY change only: their terminal's
  state and mirror, its buffer's name (R38), its directory and remote host (R39), its
  waiting state (R45), the link under a cell (opened only by the owner's command, R40),
  the daemon's summary of the session (R85, R130), and the replies of R2.
- **R151** Every reply to a query MUST be made from the terminal's own state (cursor,
  size, colours, modes, the terminfo name); none MAY contain text the program chose: no
  title report (`CSI 20 t`, `CSI 21 t`), no answerback to ENQ, no echo of an OSC or DCS
  string.
- **R152** A directory reported by OSC 7 MUST be only the buffer's default directory: a
  feature that would run a project's code there (version control, direnv, a language
  server, `terminal-run`) MUST keep its trust check of that directory
  (`spec/security/grants-trust.md`), and no report trusts a directory or answers a
  question.
- **R153** A terminal state MUST keep at most `ATTENTION_KEPT` = 16 bells and
  notifications between two takes (the oldest dropped); a session's published state at
  most `PROMPT_EVENTS_KEPT` = 1024 prompt events and 1024 attentions.
- **R154** The remote host an OSC 7 report names (R39) MUST only label the terminal: it
  MUST NOT run ssh, connect anywhere or choose the daemon the terminal uses.
- **R155** A local terminal's programs get `EDITOR`, `VISUAL`, `EDOM_EDITOR`,
  `EDOM_EDIT_SOCKET` and, when the server has one, `EDOM_EDIT_TOKEN`: any program in the
  terminal may use the editor server as `edom-edit` does
  (`spec/platform/remote-control.md`). A remote terminal's get none of them (R100).
- **R156** `ZDOTDIR` MUST be set to the editor server's shim only when the terminal shell's
  file name is `zsh`, and the user's own `ZDOTDIR` then passed as `EDOM_USER_ZDOTDIR`; the
  shim lives in the editor server's private directory. Its files MUST be written again
  before each zsh starts if they have gone or changed (macOS clears old files under
  `$TMPDIR`, and a zsh with an empty `ZDOTDIR` reads none of the user's startup files);
  when they cannot be, `ZDOTDIR` MUST NOT be set. At the first interactive prompt the
  shim binds `C-g` to zsh's `edit-command-line` widget in its Emacs and vi keymaps.

### 4.21 The environment sent to the daemon

- **R157** A daemon session's environment MUST be the one a local pty of the same command
  would get: the editor's environment, the command's variables over it, the command's
  unset names removed after them, and `PATH` with only its absolute entries (as
  `spec/platform/processes.md` says of the choke point's spawn). A variable whose name or
  value is not UTF-8 cannot be sent and MUST be left out.
- **R158** A `Create` is at most `FRAME_LIMIT` bytes encoded; one larger MUST fail the
  terminal with `cannot start a terminal: ERROR` and leave no session in the daemon.

### 4.22 The editor's thread

- **R159** Nothing that waits for the daemon MUST run on the editor's thread except the
  foreground question of R26, for the local daemon as for a remote one (R101): reaching or
  starting it (up to `START_TIMEOUT`), creating, attaching (a snapshot of up to
  `SNAPSHOT_LIMIT`, up to `SNAPSHOT_TIMEOUT`), restoring a snapshot, listing and killing
  run on threads whose answers the editor takes in its poll.
- **R160** The 100 ms of R26 MUST bound the whole foreground question: the wait for the
  client's request connection (another thread's request may hold it), a new connection
  and its hello, and the answer. Past it the answer is "none".
- **R161** `terminal-remote`'s list of hosts (R100) MUST read at most 64 ssh configuration
  files in all, each only when it is a regular file (never a FIFO or a device, which
  `spec/core/files.md`'s reads refuse), each at most 1 MiB, at most 4 `Include` levels deep.

### 4.23 Who may change all this

- **R162** The terminal shell, the daemon's directory and executable, the ssh program and
  the remote command (`set_terminal_shell`, `set_ptyd`, `set_terminal_remote_ssh`,
  `set_terminal_remote_command`, `--ptyd-dir`, `--remote-ptyd`) MUST be the owner's: no
  Lisp setting, package API item or remote-control method reaches them.
- **R163** A process of the user that reads `ptyd.token` (or runs a relay, SEC-0113) MAY do
  everything a client may: list sessions, take one (the editor's buffer then says
  `[Attached by another client]`, R109, and does not take it back), read its screen and
  scrollback, type into it, kill it, and create any program. It MUST NOT learn a session's
  environment (R77) through the daemon.
- **R164** Code that can connect to a Unix socket as the user but cannot read the user's
  files MUST NOT make the daemon do anything: without the token nothing is answered but a
  refusal (R68). A guarded package can do neither (its guard refuses `runtime/unix-socket`
  and files outside its directory) and never runs `edom-ptyd` (SEC-0113); that guard is
  in-process and best-effort until the sandbox (SEC-0108).

### 4.24 Hardening, third pass (2026-11-22)

- **R165** The daemon's accept loop MUST back off after a failed `accept` as
  [broker](../security/broker.md#R61) says: a daemon out of descriptors (each session
  holds its pty and each connection a socket) waits 100 ms between tries instead of
  spinning. (D32.)
- **R166** *What a kept session's shell was told outlives the run that told it.* A shell
  in a session `edom-ptyd` keeps across a restart of edom still has the `EDOM_TERMINAL`,
  `EDOM_EDIT_SOCKET`, `EDITOR` and `VISUAL` of the run that started it
  ([remote-control](remote-control.md#R74)). So: `EDOM_TERMINAL` MUST name the terminal in
  a way a later run understands (its session id, or a serial the session's meta keeps and
  the next run takes again when it reattaches), never a counter that starts from 1 in
  each run, so that `edom-edit` from an old shell never picks the window of another
  terminal; and `EDITOR` MUST be a path that stays valid across an update of the app
  (a stable link beside the edit socket, not the bundle's path, which App Translocation
  and a moved app change). (D33.)
- **R167** *Descriptors.* Creating or attaching a session MUST count against
  [processes](processes.md#R79)'s reserve in the editor, and the daemon MUST refuse a
  `Create` with `Error("edom-ptyd has too many open files")` when fewer than 64
  descriptors are left below its own soft limit, rather than fail half way (R148).

### 4.25 Hardening, fifth pass (2026-11-22)

- **R168** *A relay of a newer edom-ptyd.* The relay MUST write the preamble of the
  highest mux version the editor said it reads, `edom-ptyd mux 1\n` when it said none
  ([remote-files R133](remote-files.md#R133)), so that updating `edom-ptyd` on a host never
  takes an older edom's remote terminals away. (D35.)
- **R169** *A channel's open waits on no other channel.* Connecting a new channel to the
  daemon (and starting the daemon, R91) MUST happen off the relay's frame reader
  ([remote-files R141](remote-files.md#R141)): other terminals' keys and output, and the
  files channel, go on meanwhile. (D36.)

- **R170** *A terminal of a host keeps a remote directory.* A terminal of a host's daemon
  MUST keep a remote directory ([remote-files R177](remote-files.md#R177)): its OSC 7 MUST
  be a remote name on its identity or be ignored, and one opened by host name MUST start in
  the host's home as a remote name, not `~` here.

### 4.26 Password reads (2026-11-24)

- **R171** *A password read.* A terminal's program reads a password while its pty's local
  modes have `ECHO` clear and `ICANON` set (`edom_terminal::secret_modes`), as `sudo`,
  `ssh`, `passwd`, `gpg` and `read -s` set them; echo off in raw mode (an editor, `less`)
  is not one. `Editor::terminal_reads_secret` says so for a terminal buffer, `false` once
  its program ended. It is what spec/shell/app.md#R113 turns secure event input on for.
- **R172** *Looked at off the editor's thread.* A session MUST look at its pty's settings
  (`tcgetattr` on the master) only on its own threads: after a chunk of output (at most
  every 10 ms while output floods), and every 100 ms (`SECRET_POLL`) on the writer thread
  while the editor watches it (`watch_secret`, the terminal the window with the keyboard
  shows; one at a time, `Editor::terminal_watch_secret`) or while a password is read, so
  that echo coming back with no output after it is seen within 100 ms. The editor reads a
  flag (`Session::reads_secret`) and is woken when it changes.
- **R173** *In the daemon.* For a program in `edom-ptyd` the daemon looks at the pty: after
  each chunk of output and every 100 ms while a client is attached, and it MUST send an
  attached client of version 4 or later `Secret { on }` after the snapshot and whenever the
  state changes, in the stream under the session's lock. A client of version 4 takes it as
  the session's state (`Control::reads_secret`); a client of an older daemon (version 3 or
  less) knows nothing of password reads (D39).
- **R174** *A lost link knows nothing.* When the link to the daemon ends without the
  program's end (the daemon gone, a host's connection dropped, a `Detached`), the
  client MUST stop reporting the last `Secret` it was told: the state is unknown until a
  new attach's snapshot says it (R173), and a terminal kept on screen for that attach
  (TERM-0041) does not hold secure event input on by itself.
- **R175** *What a password read in a terminal is not.* R171 sees only the terminal's own
  pty: a password read by a program behind a raw-mode relay (`ssh` without edom's host
  terminals, `mosh`, `tmux` or `screen` attached here, `docker exec -it`,
  `kubectl exec -it`) is not one, since the relay keeps the local pty raw; the shell MUST
  NOT claim it protects such a read. Terminals on a host through `edom-ptyd` (R173) are
  looked at there.

### 4.27 Hardening, twelfth pass (2026-11-28): the parser in edom's process

- **R176** *The library that reads a program's output keeps its checks.* libghostty-vt
  parses, in edom's own process, every byte a terminal's program writes (a file `cat`ed
  from a cloned repository, a remote shell, a host's daemon over the relay) and every
  snapshot a daemon sends (`Terminal::restore`, up to 512 MiB from a host, R132), and in
  `edom-ptyd` the same bytes again. It MUST be built with Zig's runtime safety checks on
  (`-Doptimize=ReleaseSafe`, not `ReleaseFast` or `Debug` with checks stripped), so that an
  out-of-bounds index, an integer overflow or an unreachable branch reached by hostile
  input stops the process instead of corrupting its memory. A daemon or relay stopped this
  way is a lost connection (R103, R109); a start of edom that stopped in a restore SHOULD
  not attach that session again unasked at the next start (`spec/shell/app.md`'s safe
  mode). The build's optimize mode MUST be stated in `nix/libghostty-vt.nix` with this
  reason.

## 5. State and persistence

In memory (editor): per terminal buffer, the session, its grid copy, the prompt marks of
the mirrored scrollback lines, base name, title, directory, ESC mode, modes, explicit size,
last and running command, remote host, peek, waiting instant, statistics, daemon link
state; per editor, the daemon client, remote clients by host, the host history, pending
renames. In memory (daemon): sessions with their terminal states, metas, summaries
(title, directory, size, attached, exit, attention), the token.

On disk:

- Daemon directory (mode 0700): `ptyd.lock` (empty, 0600), `ptyd.token` (64 hex
  characters, 0600, no newline), `ptyd.sock` (0600); transiently `ptyd.token.PID`.
- Session file: the entries of R114, in the session file's s-expression syntax
  (grammar in the session specification):

  ```text
  buffer-entry  ::= (buffer (name STRING) (terminal STRING) (point INT)
                            [(ptyd STRING)] [(host STRING)] ...)
  remote-hosts  ::= (remote-hosts STRING*)
  ```

- Nothing of a terminal's screen or scrollback is written to disk by edom or the daemon.

Unreadable files: a token file that is not private MUST make the client fail with the
error of R118 (no connection is made); a non-private daemon directory MUST make the daemon
refuse to start and the client refuse to connect; a remembered host that is not valid is
dropped on restore (R105); an unknown buffer kind is dropped (R116).

Planted or changed files: every file of the daemon directory is checked where it is used,
not trusted for where it is. A planted `ptyd.sock` (a socket of another user, a link, a
file) is refused by R117 and a stale one replaced under the lock (R64); a `ptyd.token`
that is a link, another user's, readable by others or longer than 4096 bytes is refused
(R118, R138); `ptyd.lock` is only ever locked, never read; a directory or a parent that
others may change is not private (R61, R140). A token written by a crashed daemon is
replaced at the next start (R63); a client holding the old one is refused and reads the
new one on its next connection (R118). A session file's `(ptyd "ID")` and `(host "HOST")`
are checked as anything a daemon sends is (R133, R96) before use; the session file names
no program (a restored terminal runs the terminal shell, R115).

## 6. Errors

| Kind / where | Message | When |
|---|---|---|
| `terminal-error` | `Cannot start a terminal: ERROR` | the session could not start |
| `terminal-error` | the choke point's message | R12 |
| `terminal-error` | `buffer ID is not a terminal`, `The terminal's program has exited` | R47 |
| `terminal-error` | `No link at point`, `Not a URL: URI`, `Cannot open TARGET: no support for SCHEME: URLs` | R40 |
| `terminal-error` | `No command output: the shell marks no prompts (OSC 133)` | R43 |
| `terminal-error` | `This terminal's program runs in edom: it cannot be detached` | R51 |
| `terminal-error` | `Terminal sessions are off` | attaching without a daemon |
| `terminal-error` | `cannot start a terminal: ...`, `cannot attach ID: ...` | daemon errors (`ptyd_error`) |
| `terminal-error` | `Not a host name: "HOST"` | R96 |
| `terminal-error` | `Not a terminal on another machine`, `Its shell on HOST was never started: ...` | R104 |
| `terminal-error` | `edom remembers no host`, `HOST is not a host edom remembers` | R106 |
| message | `Terminal sessions are off (terminals end with edom): ERROR` | R60 |
| message | `NAME: the program has exited`, `NAME: attached by another client`, `NAME: the connection to HOST was lost; reconnecting` | R46, R109, R103 |
| prompt | `Paste N lines that the program would run as typed?`, `Open TARGET? WHY.`, `Terminal NAME: detach (keep it running) or kill?` | R27, R40, R52 |
| daemon `Refused` | R66, R67, R68 | connection refused |
| daemon `Error` | `no session ID`, `too long`, `the session's meta is too long`, `edom-ptyd runs 64 sessions already`, `PROGRAM: ERROR`, `cannot take the screen of ID: ERROR`, `unexpected ...` | R78 to R86 |
| client `io::Error` | `DIR is not private (WHY)`, `SOCKET is not this user's socket`, `the daemon is another user's`, `edom-ptyd did not answer as expected`, `edom-ptyd: unexpected answer`, `edom-ptyd: no snapshot`, `cannot restore ID: ERROR`, `edom-ptyd: a frame of N bytes`, ... | R73, R117 to R121 |
| mux | `edom-ptyd did not answer (is it installed there?)`, `the other side sent more than it was allowed`, `the other side opened a channel`, `a channel was opened twice`, `a frame of unknown kind K`, `the connection ended`, `the connection broke: ERROR` | R92 to R95 |
| `edom-ptyd` stderr | `usage: ...`, `edom-ptyd: no --dir and no HOME`, `edom-ptyd: DIR: ERROR` | §3.5 |
| `terminal-error` | `NAME is not reading its input` | R128 |
| daemon `Error` | `the program's path is too long`, `the directory is too long` | R130 |
| client `io::Error` | `edom-ptyd: not a session id`, `DIR is not private (a parent others may change)`, `cannot make a private directory to bind the socket in` | R133, R140, R142 |

## 7. Security

- **Principal.** A local terminal's program is started by the core through the process
  choke point as the terminal (the shell allowed as a core program of the `terminal`
  grant, R14); ssh for remote hosts as `Core("terminal")` (R97). `terminal-run` adds the
  trust check (`spec/platform/processes.md`). Commands that send to the program are
  `external`.
- **Untrusted input.** Everything the program writes is untrusted: it reaches the terminal
  state (bounded by the scrollback limits and the 1 MiB continuation limit), titles
  (cleaned, R38), OSC 7 (length- and character-bounded, R39), OSC 8 (opened only through
  `browse-url`'s rules and asked about when the shown text names another host or the
  target is a file, R40), URLs in its text (opened only by the owner's key or click, `http`
  and `https` only, R178 to R180), notifications (512 bytes kept in the daemon, R85), and OSC 52
  (ignored, R8). Pastes that a shell would run line by line are asked about (R27).
- **The daemon's door.** Three checks must all pass: the socket is in a private directory
  (both sides check, R61, R117), the peer is the daemon's own uid (R66), and the hello
  carries the token only that uid can read (R68). The token stops code that can reach the
  socket as the user but cannot read the user's files (SEC-0083). It does not stop a
  process of the user that can read `ptyd.token` or run `edom-ptyd --stdio` or `--mux`,
  which inject the token themselves (R90, R91): running a relay is reading the token, since
  the relay runs as the user (here, or on a remote host over the user's ssh) and reads it
  with the user's rights (SEC-0113). The one principal that may run a granted program but
  can neither read files nor connect to sockets, a guarded package, never runs `edom-ptyd`
  ([broker](../security/broker.md#R39)).
- **Downgrade.** A client falls back to versions 2 and 1 (R119), which carry no token; a
  daemon of this build refuses them (R68), so the fallback only reaches daemons from
  before the token.
- **Environments** stay in the daemon: a session info carries none (R77); the daemon's
  own environment is not passed to programs (R81), except the seven variables of R82 for a
  login shell.
- **Bounds.** 64 sessions, 64 connections, frames of 1 MiB (snapshots 512 MiB), metas of
  4 KiB, notices of 512 bytes, a hello within 5 s, a client that reads nothing for 5 s let
  go, mux windows of 1 MiB per channel and preamble noise of 64 KiB.
- **Remote hosts.** The host is checked not to be an option or shell word (R96), ssh is
  `/usr/bin/ssh` in batch mode (no prompt can be answered, R97). A remote daemon is
  trusted as far as the owner's ssh trusts the host: it can send a snapshot of up to
  512 MiB that edom reads into memory and libghostty decodes, and its titles, metas and
  notices reach the editor (see Divergences D9).

### Attackers

| Attacker | Can reach | Cannot | Choke point | Test |
|---|---|---|---|---|
| A program in a terminal, or what it prints (a file `cat`ed, a remote shell) | its terminal's state, mirror, name, directory, waiting state, the replies of R2; as a program, the user's account and the editor server (R155) | the clipboard and kill ring (R8), files, programs, other terminals, settings, grants, trust (R150); text in a reply (R151); trust through OSC 7 (R152) | libghostty-vt with no clipboard callback; `shown_name` (R38); `reported_dir` (R39); `link_check::doubt` (R40); the paste question (R27); trust checks of the features (R152) | `terminal/tests/state.rs::clipboard_requests_of_a_program_are_ignored`, `core/tests/terminal.rs::directory_title_and_links_come_from_the_shell`; R150, R151, R152 untested |
| A remote host's daemon or relay | frames up to the limits of R73, R92, R93, R131; a snapshot for libghostty's decoder; titles, metas, notices, ids, error text | the editor's thread (R101, R159); memory past the limits; unclean text on screen (R110, R111, R134); ids that are not ids (R133) | `wire::read_frame`, `mux`'s window, `shown_name`, `valid_host` (R96) | mux and remote tests of §9; R131, R133, R134 untested |
| Another local user | nothing | the socket (private directory, R61, R117, R140; peer uid, R66) | the directory checks and `getpeereid` | `terminal/tests/ptyd.rs::a_directory_others_may_enter_is_refused`, `::another_user_and_another_version_are_refused` |
| A process of the same user | everything R163 lists | a session's environment (R77) | the token (R68), which it can read: out of scope (threat model) | `core/tests/terminal_sessions.rs::a_session_taken_by_another_client_is_let_go_and_kept` |
| Code that reaches sockets but not files (a confused deputy; a guarded package if its guard failed) | a refusal | any request (R164) | the token (R68); for a guarded package also the in-process Racket guard, best-effort until SEC-0108 | `terminal/tests/ptyd.rs::a_hello_without_the_daemons_token_is_refused`, `lisp/runtime/tests/package-test.rkt` ("a package cannot reach the runtime's sockets, client or Elisp internals"), `core/tests/grants.rs::a_guarded_package_never_runs_edoms_own_relays` |

### Past findings and the rules that keep them fixed

| Finding | Rule (stated in general) |
|---|---|
| C2 (audit 2026-11-20): guarded code could reach ptyd through `runtime/unix-socket` and `Create /bin/sh` | R68, R164 |
| M (audit 2026-11-20): ptyd authenticated by uid only | R66, R68, R125 |
| F-16: OSC 8 links hide where they go | R40 |
| F-17: OSC 0/2 titles and OSC 7 directories believed | R38, R39, R152, R154 |
| F-23: OSC 52 and query echoes | R8, R151 |
| F-26: the zsh shim | R156 |
| F-32: the daemon serves every process of the user | R61, R66, R68, R163 |
| F-33: a remote host writes the frames edom reads | R73, R92, R93, R96 to R98, R131, R132, R133, R134 |
| SEC-0083 / D12 (SEC-0113): relays inject the token | R90, R91, R139, R164 |
| SEC-0097: socket reachable before its chmod | R64, R142 |
| SEC-0101: names others choose | R38, R110, R111, R134 |
| SEC-0114: OSC 52 | R8 |
| Process-group kill (spec-found) | R145, R147 |
| Remote shell left running when its buffer went (spec-found) | R123 |

## 8. Performance

- **P1** The session's reader MUST read and parse at most `READ_CHUNK` = 64 KiB under the
  lock at a time and publish at most every `PUBLISH_INTERVAL` = 8 ms while output keeps
  coming; a full resync at most every `RESYNC_INTERVAL` = 100 ms and only after
  `RESYNC_QUIET` = 30 ms without output. Test:
  `terminal/tests/session.rs::a_flood_stays_bounded_and_the_copy_stays_quick`.
- **P2** A flooding program MUST NOT hold up the editor's thread; applying an update costs
  the rows that changed. Tests: `core/tests/terminal.rs::real_flooding_program_does_not_hold_up_the_editor`,
  `core/tests/terminal.rs::mirroring_a_key_costs_the_rows_it_changes`. Bench:
  `cargo run --release -p petra --example flood_bench`.
- **P3** The editor's thread waits at most 100 ms for a daemon's foreground answer (R26)
  and never on the network otherwise (R101). Unchecked by a timing test.
- **P4** Memory of a daemon session is about that of the terminal state (6.8 MiB for
  9,459 lines at 80 columns; snapshot 2.9 MiB). Measurement:
  `terminal/tests/ptyd.rs::memory_of_a_full_scrollback` (prints, asserts no bound).
- **P5** The daemon's memory is bounded by R128 to R131: at most 80 sessions (64 running,
  16 ended), each at most 64 MiB of scrollback, a 1 MiB continuation, 4 MiB of queued
  input, and 64 connections each holding at most one frame of 1 MiB. No test.
- **P6** The editor's thread MUST NOT wait for a daemon, local or remote, for more than
  100 ms in one command (R26, R159, R160), nor read more than 64 MiB of ssh configuration
  for one prompt (R161). No timing test.

## 9. Conformance

| Rule | Test |
|---|---|
| R1, R4, R5 | `terminal/tests/state.rs::title_directory_and_hyperlinks_are_kept` |
| R2, R11 | `terminal/tests/state.rs::queries_are_answered_through_the_reply_queue`, `terminal/tests/state.rs::the_theme_sets_the_default_colours_the_palette_and_the_answers_to_queries`, `terminal/tests/pty.rs::the_terminals_replies_reach_the_program` |
| R3 | unchecked |
| R6 | `terminal/tests/state.rs::osc_133_marks_prompts_input_and_output` |
| R7 | `terminal/tests/state.rs::a_bell_and_desktop_notifications_ask_for_attention` |
| R8 | `terminal/tests/state.rs::clipboard_requests_of_a_program_are_ignored` |
| R9 | `terminal/tests/session.rs::synchronized_output_is_not_shown_until_the_program_ends_it` |
| R10 | `terminal/tests/ptyd.rs::a_snapshot_brings_back_screen_scrollback_title_and_modes`, `terminal/tests/remote.rs::scrollback_keeps_its_colours_through_a_snapshot_and_an_attach` |
| R12, R13 (TERM only), R14 | `core/tests/terminal.rs::a_terminal_starts_through_the_choke_point_with_its_environment`; `EDOM_TERMINAL` and the editor server's variables: `core/tests/edit_server.rs::terminals_are_given_the_client_as_editor`; `COLORTERM`, `TERM_PROGRAM`, `LANG` and R14 unchecked |
| R15 | `core/tests/terminal.rs::a_terminal_is_in_vterm_mode_and_its_hook_runs`, `core/tests/terminal.rs::the_owners_terminal_keys_resolve_and_work` |
| R20 | `core/tests/terminal.rs::describe_key_in_insert_state_names_the_pass_through_command`, `core/tests/terminal.rs::keys_typed_in_insert_state_reach_the_program_and_its_echo_the_buffer` |
| R21 | `core/tests/terminal.rs::real_keys_reach_the_program_in_legacy_encoding`, `core/tests/terminal.rs::real_keys_reach_the_program_in_the_kitty_protocol`, `core/src/terminal.rs::tests::chords_become_key_presses` (only Kitty's disambiguate flag) |
| R22 | `core/tests/terminal.rs::escape_leaves_insert_state_unless_a_full_screen_program_runs`, `core/tests/terminal.rs::escape_leaves_insert_state_for_claude_code_and_reaches_it_from_normal_state` |
| R23 | `core/tests/terminal.rs::escape_leaves_insert_state_for_claude_code_and_reaches_it_from_normal_state` |
| R24, R25 | `core/tests/terminal.rs::real_operators_on_the_input_line_drive_the_shells_line_editor`, `core/tests/terminal.rs::real_motions_know_the_input_line`, `core/tests/terminal.rs::a_dim_suggestion_after_the_cursor_is_not_input` |
| R26 | `terminal/tests/pty.rs::the_foreground_program_is_named_by_the_kernel`, `terminal/tests/ptyd.rs::the_foreground_program_is_named`; the 100 ms wait unchecked |
| R27 | `core/tests/terminal.rs::real_pastes_are_bracketed_and_focus_is_reported`, `core/tests/terminal.rs::directory_title_and_links_come_from_the_shell`, `core/tests/command_keys.rs::terminals_copy_their_scrollback_and_paste_to_the_program` |
| R28 | `core/tests/terminal.rs::real_pastes_are_bracketed_and_focus_is_reported` |
| R29 | `core/tests/terminal.rs::the_wheel_scrolls_back_through_the_scrollback_until_a_key_is_typed`; waiting part: `core/tests/terminal_sessions.rs::a_notification_while_detached_waits_for_the_owner_and_the_list_says_so` |
| R30 | `terminal/tests/state.rs::output_that_scrolls_off_is_kept_as_scrollback`; the byte limit unchecked |
| R31, R32 | `core/tests/terminal.rs::real_shell_output_is_mirrored_outside_the_undo_log`, `terminal/tests/session.rs::lines_that_scroll_off_are_followed_into_the_scrollback`, `terminal/tests/session.rs::a_burst_longer_than_the_screen_is_taken_again_as_a_whole`, `core/tests/terminal.rs::mirroring_a_key_costs_the_rows_it_changes` |
| R33 | `core/tests/terminal.rs::real_splitting_the_window_changes_stty_size`, `terminal/tests/pty.rs::a_resize_reaches_the_program` |
| R34, R35 | `core/tests/terminal.rs::normal_state_works_on_the_scrollback_and_i_returns_to_the_program`, `core/tests/terminal.rs::real_normal_state_shows_point_the_selection_and_the_scrollback` |
| R177 | `terminal/src/shape_request.rs::tests::a_shape_asked_for_is_seen_and_the_default_is_not`, `a_reset_or_the_alternate_screen_forgets_the_shape`; `engine/tests/terminal_live.rs::a_full_screen_program_that_asks_for_no_shape_gets_the_insert_state_bar`; a terminal reattached from edom-ptyd forgets the request (unchecked) |
| R36 | `terminal/tests/session.rs::mouse_modes_are_followed_and_the_wheel_is_encoded_by_them`, `core/tests/terminal.rs::the_wheel_scrolls_back_through_the_scrollback_until_a_key_is_typed`, `core/tests/terminal.rs::the_wheel_goes_to_a_program_that_takes_the_mouse_or_as_arrows_on_the_alternate_screen`, `core/tests/terminal.rs::in_normal_state_the_wheel_moves_the_view_and_point_stays_in_it`, `core/tests/terminal.rs::in_normal_state_the_wheel_goes_to_a_program_on_the_alternate_screen`, `core/tests/terminal.rs::normal_j_and_k_scroll_a_fullscreen_program_only_past_the_edges` |
| R37 | unchecked |
| R38 | `core/tests/terminal.rs::directory_title_and_links_come_from_the_shell`; cleaning: `core/src/unicode.rs` tests (SEC-0101) |
| R39 | `core/src/terminal.rs::tests::reported_directories_are_paths`, `core/src/terminal.rs::tests::reported_hosts_are_remote_unless_they_name_this_machine`, `core/tests/terminal.rs::directory_title_and_links_come_from_the_shell`, `core/tests/terminal.rs::a_reported_directory_that_looks_remote_starts_no_connection` |
| R40 | `core/tests/terminal.rs::directory_title_and_links_come_from_the_shell`, `core/tests/terminal_links.rs::no_other_scheme_opens`, `core/tests/terminal_links.rs::ret_on_a_hyperlink_opens_its_address`, `core/tests/terminal_links.rs::a_hyperlinks_text_goes_over_the_rows_it_is_broken_onto`, `core/src/link_check.rs` tests |
| R178 | `core/tests/terminal_links.rs::ret_on_a_url_opens_it`, `core/tests/terminal_links.rs::ret_elsewhere_moves_down_as_before`, `core/tests/terminal_links.rs::no_other_scheme_opens`, `core/tests/terminal_links.rs::ret_on_a_hyperlink_opens_its_address` |
| R179 | `core/tests/terminal_links.rs::a_url_ends_where_the_text_around_it_goes_on`, `core/tests/terminal_links.rs::a_url_the_terminal_wrapped_is_whole_from_every_row`, `core/tests/terminal_links.rs::a_wrapped_url_printed_piece_by_piece_is_whole_in_the_scrollback`, `core/tests/terminal_links.rs::a_url_the_program_broke_over_indented_rows_is_put_together`, `core/tests/terminal_links.rs::a_url_does_not_take_in_the_line_after_it` |
| R180 | `engine/tests/terminal_live.rs::a_click_on_a_url_in_a_terminal_opens_it`, `engine/tests/terminal_live.rs::a_drag_from_a_url_in_a_terminal_selects_and_opens_nothing`, `engine/tests/terminal_live.rs::a_click_in_a_terminals_scrollback_is_on_what_is_seen_there`; the front end's part (the release, Command) unchecked |
| R41 | unchecked (TERM-0012) |
| R42, R43 | `core/tests/terminal.rs::prompt_jumps_land_on_prompt_rows_and_the_last_output_is_yanked` |
| R44 | `core/tests/terminal.rs::the_last_commands_exit_code_is_kept` |
| R45 | `core/tests/terminal_sessions.rs::a_notification_while_detached_waits_for_the_owner_and_the_list_says_so`; the bell rule while attached unchecked |
| R46, R49 | `core/tests/terminal.rs::an_exited_program_takes_its_buffer_with_it`, `core/tests/terminal.rs::an_exited_program_says_so_and_the_buffer_stays_until_killed`, `core/tests/terminal_run.rs::the_command_runs_on_a_terminal_in_the_directory_and_takes_the_password_there` |
| R47 | unchecked |
| R48 | `core/tests/terminal.rs::killing_a_terminal_buffer_kills_its_program` |
| R50, R51 | `core/tests/terminal_sessions.rs::terminal_kill_and_terminal_detach_do_not_ask` |
| R52 | `core/tests/terminal_sessions.rs::closing_asks_and_detach_keeps_the_program` |
| R53 | `terminal/tests/remote.rs::a_dropped_connection_is_opened_again_and_nothing_written_meanwhile_is_lost` (relay side); editor side unchecked |
| R54 | `core/tests/terminal_sessions.rs::an_editor_that_crashes_leaves_its_programs_running` |
| R60 | `core/tests/terminal_sessions.rs::a_terminal_in_the_daemon_works_as_a_local_one`, `core/tests/terminal_sessions.rs::without_the_daemon_terminals_stay_in_edom`; the failure message unchecked |
| R61 | `terminal/tests/ptyd.rs::a_directory_others_may_enter_is_refused` |
| R62 | `terminal/tests/ptyd.rs::a_second_daemon_on_the_same_directory_gives_way` |
| R63 | `terminal/tests/ptyd.rs::a_hello_without_the_daemons_token_is_refused` (mode 0600, 64 characters); the rename unchecked |
| R64 | `terminal/tests/ptyd.rs::the_socket_is_private_and_the_token_is_read_only_from_a_private_file`, `terminal/src/lib.rs::tests::a_private_socket_is_bound_beside_and_renamed_into_place`; stale socket: `terminal/tests/ptyd.rs::another_user_and_another_version_are_refused` (restart on the same directory) |
| R65 | unchecked |
| R66, R68 | `terminal/tests/ptyd.rs::another_user_and_another_version_are_refused`, `terminal/tests/ptyd.rs::a_hello_without_the_daemons_token_is_refused`, `terminal/tests/remote.rs::a_client_of_version_1_is_refused` |
| R67 | unchecked |
| R69 | `terminal/tests/ptyd.rs::the_stdio_relay_carries_a_connection` |
| R70, R72 | `terminal/tests/ptyd.rs::an_idle_daemon_exits_by_itself`; the 1 s reap wait unchecked |
| R71 | test helpers' `Daemon` drop (`terminal/tests/ptyd.rs`), not asserted on its own |
| R73, R74, R75, R76, R77 | `terminal/src/ptyd/wire.rs::tests::every_message_comes_back_as_it_went`, `terminal/src/ptyd/wire.rs::tests::bad_frames_are_refused`, `terminal/src/ptyd/wire.rs::tests::version_1_has_no_new_fields_and_no_resized` |
| R78 | `terminal/tests/ptyd.rs::killing_a_session_stops_its_program`, `terminal/tests/ptyd.rs::the_foreground_program_is_named`; the `unexpected` errors unchecked |
| R79, R80 | unchecked |
| R81 | `terminal/tests/ptyd.rs::a_snapshot_brings_back_screen_scrollback_title_and_modes`; environment exactness unchecked |
| R82 | `terminal/tests/remote.rs::an_empty_program_is_the_login_shell_at_home` |
| R83 | unchecked |
| R84 | `terminal/tests/ptyd.rs::exit_statuses_reach_the_client_and_ended_sessions_wait_to_be_seen`, `terminal/tests/ptyd.rs::killing_a_session_stops_its_program` |
| R85 | `terminal/tests/remote.rs::a_bell_and_a_notification_while_detached_are_kept_for_the_next_attach` |
| R86 | `terminal/tests/ptyd.rs::a_second_client_takes_the_session_and_the_first_is_told`, `core/tests/terminal_sessions.rs::a_session_taken_by_another_client_is_let_go_and_kept` |
| R87 | `terminal/tests/ptyd.rs::output_written_while_detached_is_there_on_attaching_again`, `terminal/tests/ptyd.rs::scrollback_comes_back_as_lines` |
| R88 | `terminal/tests/ptyd.rs::a_resize_reaches_the_program_and_the_daemon`, `terminal/tests/remote.rs::the_client_takes_its_size_from_the_daemons_acknowledgement` |
| R89 | `terminal/tests/ptyd.rs::killing_a_session_stops_its_program`; the 5 s write timeout unchecked |
| R117 | `terminal/tests/ptyd.rs::a_directory_others_may_enter_is_refused`, `terminal/tests/ptyd.rs::another_user_and_another_version_are_refused` |
| R118 | `terminal/tests/ptyd.rs::a_hello_without_the_daemons_token_is_refused`, `::the_socket_is_private_and_the_token_is_read_only_from_a_private_file` |
| R119 | `terminal/tests/ptyd.rs::a_daemon_from_before_the_token_is_reached_in_its_own_version` |
| R120, R121 | unchecked |
| R122 | `terminal/tests/ptyd.rs::an_idle_daemon_exits_by_itself` (start on demand); the environment and session leader unchecked |
| R90 | `terminal/tests/ptyd.rs::the_stdio_relay_carries_a_connection`, `core/tests/grants.rs::a_guarded_package_never_runs_edoms_own_relays` |
| R91, R94 | `terminal/tests/remote.rs::two_sessions_on_one_host_share_one_ssh`, `terminal/tests/remote.rs::noise_from_the_remote_shell_before_the_relay_is_skipped`, `terminal/src/ptyd/mux.rs::tests::channels_are_separate_and_noise_before_the_preamble_is_skipped`, `terminal/src/ptyd/mux.rs::tests::a_relay_that_never_answers_is_an_error_with_what_it_said`, `terminal/src/ptyd/mux.rs::tests::a_refused_channel_says_why` |
| R92, R93 | `terminal/src/ptyd/mux.rs::tests::a_reader_that_stops_holds_back_only_its_own_channel`; the stream-ending violations unchecked |
| R95 | `terminal/src/ptyd/mux.rs::tests::the_end_of_the_stream_ends_every_channel_and_says_why` |
| R96 | `terminal/src/ptyd/remote.rs::tests::hosts_are_not_options_or_shell_words`, `terminal/tests/remote.rs::hosts_that_look_like_options_are_refused` |
| R97 | `terminal/src/ptyd/remote.rs::tests::the_host_comes_after_the_options_and_their_end`, `terminal/tests/remote.rs::an_unreachable_host_says_why_and_is_not_retried_at_once`, `core/tests/terminal_remote.rs::a_shell_on_another_machine_and_a_second_over_the_same_ssh` |
| R98 | unchecked (tests always set a stand-in) |
| R99 | `core/tests/terminal_remote.rs::a_shell_on_another_machine_and_a_second_over_the_same_ssh` (the ssh ends with the editor); `SSH_GRACE` unchecked |
| R100 | `core/src/terminal/remote.rs::tests::hosts_and_includes_of_an_ssh_config`, `core/src/terminal/remote.rs::tests::globs_match_as_ssh_includes_do`, `core/src/terminal/remote.rs::tests::a_remote_terminal_is_named_after_its_host`; the spec's environment unchecked |
| R101 | unchecked |
| R102, R103 | `core/tests/terminal_remote.rs::a_dropped_connection_shows_disconnected_and_comes_back`, `core/tests/terminal_remote.rs::an_unreachable_host_says_so_in_its_buffer`; the backoff schedule unchecked |
| R104 | `core/tests/terminal_remote.rs::a_saved_session_reattaches_a_remote_terminal_or_keeps_a_placeholder` |
| R105 | unchecked |
| R106 | `core/tests/terminal_remote.rs::an_unreachable_host_is_forgotten_from_the_sessions_list` |
| R123 | `core/tests/terminal_remote.rs::a_remote_terminal_killed_before_its_shell_came_leaves_no_shell_there` |
| R107 | `core/tests/terminal_sessions.rs::a_terminal_in_the_daemon_works_as_a_local_one` |
| R108 | unchecked |
| R109 | `core/tests/terminal_sessions.rs::a_session_taken_by_another_client_is_let_go_and_kept` |
| R110 | `core/tests/terminal_remote.rs::terminal_sessions_lists_remote_sessions_per_host`, `core/tests/terminal_sessions.rs::a_notification_while_detached_waits_for_the_owner_and_the_list_says_so`, `core/src/terminal/sessions.rs::tests::what_a_daemon_says_of_a_session_is_cleaned` |
| R111 | `core/tests/terminal_remote.rs::a_notification_while_detached_waits_for_the_owner_on_reattach`, `core/src/terminal/sessions.rs::tests::what_a_daemon_says_of_a_session_is_cleaned` |
| R112 | `core/tests/terminal_sessions.rs::sessions_without_a_buffer_are_mentioned_after_a_restore` |
| R113 | `core/tests/terminal_remote.rs::terminal_sessions_lists_remote_sessions_per_host` |
| R114, R115 | `core/tests/terminal.rs::a_restored_session_starts_terminals_again_in_their_directories`, `core/tests/terminal_sessions.rs::a_restarted_editor_attaches_its_saved_terminals_again`, `core/tests/terminal_remote.rs::a_saved_session_reattaches_a_remote_terminal_or_keeps_a_placeholder`, `core/src/terminal.rs::tests::a_saved_name_gives_back_its_base` |
| R116 | unchecked |
| R124 | `terminal/tests/ptyd.rs::another_user_and_another_version_are_refused` (a frame that is no hello), `terminal/src/ptyd/server.rs::tests::the_hello_has_one_deadline_not_one_per_read` |
| R125 | `terminal/tests/ptyd.rs::a_hello_without_the_daemons_token_is_refused` (a wrong token); other lengths unchecked |
| R126, R127 | unchecked |
| R128, R129, R130 | unchecked (divergent: D14, D15, D16) |
| R131 | `terminal/src/ptyd/wire.rs::tests::a_frame_is_not_allocated_from_its_length_alone` |
| R132 | unchecked |
| R133, R134 | `core/src/terminal/remote.rs::tests::session_ids_and_what_a_daemon_says_are_held_to_their_form` (the checks; `Created` and the session file unchecked) |
| R135 | `terminal/src/ptyd/mux.rs::tests::a_relay_that_never_answers_is_an_error_with_what_it_said` |
| R136 | unchecked |
| R137 | `terminal/src/ptyd/mux.rs::tests::a_refused_channel_says_why` (a channel without a daemon); the daemon's refusal through a channel unchecked |
| R138 | `terminal/tests/ptyd.rs::the_socket_is_private_and_the_token_is_read_only_from_a_private_file` (mode, link, size; the window itself is closed by construction) |
| R139 | `terminal/tests/ptyd.rs::the_relays_connect_only_to_a_checked_socket` (the check the relays use) |
| R140, R141 | unchecked (R140 divergent: D22) |
| R142 | `terminal/src/lib.rs::tests::a_private_socket_is_bound_beside_and_renamed_into_place` |
| R143 | unchecked (divergent: D23) |
| R144 | `terminal/tests/ptyd.rs::exit_statuses_reach_the_client_and_ended_sessions_wait_to_be_seen`, `terminal/tests/ptyd.rs::killing_a_session_stops_its_program`, `terminal/tests/ptyd.rs::a_second_client_takes_the_session_and_the_first_is_told`; R129's transition unchecked |
| R145, R146 | unchecked (divergent: D24, D25) |
| R147 | `terminal/tests/ptyd.rs::killing_a_session_stops_its_program` (the program stops); the group's `SIGHUP` unchecked |
| R148, R149 | unchecked (R148 divergent: D26) |
| R150 | `terminal/tests/state.rs::clipboard_requests_of_a_program_are_ignored` (the clipboard part); the rest unchecked |
| R151, R152, R153, R154 | unchecked |
| R155 | `core/tests/edit_server.rs::terminals_are_given_the_client_as_editor`; the remote side: unchecked (see R100) |
| R156 | `core/tests/edit_server.rs::the_zsh_shim_keeps_editor_past_the_users_startup_files`, `core/tests/edit_server.rs::terminals_are_given_the_client_as_editor` (no shim for another shell), `shell/tests/edit.rs::ctrl_g_round_trips_the_pending_zsh_command_without_submitting_it` |
| R157, R158 | unchecked (R157 divergent: D27) |
| R159, R160, R161 | unchecked (divergent: D28, D29, D30) |
| R162 | `packages/api/tests/facade.rs` (the API's surface in general); not checked by name |
| R163 | `core/tests/terminal_sessions.rs::a_session_taken_by_another_client_is_let_go_and_kept` (taking is visible); the rest is a statement of reach |
| R164 | `terminal/tests/ptyd.rs::a_hello_without_the_daemons_token_is_refused`, `lisp/runtime/tests/package-test.rkt` (test case "a package cannot reach the runtime's sockets, client or Elisp internals"), `core/tests/grants.rs::a_guarded_package_never_runs_edoms_own_relays` |
| R165 | `terminal/src/lib.rs::limit_tests::failed_accepts_back_off_from_100_ms_to_a_second` (the pause; the loop's use unchecked) |
| R166 | unchecked (third pass, 2026-11-22; D33 open) |
| R167 | `terminal/src/lib.rs::limit_tests::the_open_file_limit_is_raised_and_leaves_room` (the count; the daemon's refusal unchecked) |

Untested (third pass, 2026-11-22): R166 wholly; R165 and R167 in part.

| R168 | `terminal/src/ptyd/mux.rs::tests::a_relay_writes_what_the_editor_reads` |

Untested (fifth pass, 2026-11-22): R169, divergent (D36).

Unchecked rules: R3, R13 (`COLORTERM`, `TERM_PROGRAM`, `LANG`), R14, R30 (bytes), R37,
R41, R47, R63 (rename), R65, R67, R79, R80, R83,
R120, R121, R122 (environment, session leader), R92/R93 (violations), R98, R101, R103
(schedule), R105, R108, R116, the 100 ms wait of R26, the 5 s write timeout of R89,
SSH_GRACE of R99; of the rules added on 2026-11-21: R124 (the deadline), R126 to R134,
R136, R139 to R141, R143, R145, R146, R148, R149, R151 to R154, R157 to R161 (28 of 41),
and the parts named above
of R125, R137, R138, R144, R147, R150, R155, R162.

Twelfth pass (2026-11-28): R176 untested (a build setting, read in `nix/libghostty-vt.nix`;
D42 resolved).

Password reads (2026-11-24):

| R171 | `terminal/tests/session.rs::a_password_read_is_seen_while_echo_is_off_and_not_after`, `terminal/tests/session.rs::raw_mode_is_not_a_password_read`, `core/tests/terminal.rs::a_password_read_in_the_watched_terminal_is_reported` |
| R172 | `terminal/tests/session.rs::a_password_read_is_seen_while_echo_is_off_and_not_after`, `core/tests/terminal.rs::a_password_read_in_the_watched_terminal_is_reported` |
| R173 | `terminal/tests/ptyd.rs::the_daemon_tells_its_client_when_a_password_is_read`, `terminal/src/ptyd/wire.rs::tests::secret_is_a_message_of_version_4_only` |
| R174 | `terminal/tests/ptyd.rs::a_lost_link_stops_reporting_a_password_read` (the session's link; passes on the code D40 read, so the core's kept buffer, D40's path, is unchecked) |
| R175 | Untested (a statement of what is not detected; `terminal/tests/session.rs::raw_mode_is_not_a_password_read` checks the raw case). |

### Tests to tag

None: every test the table cites carries its `spec:` comment.

Sixth pass (2026-11-23): R170 was untested. Round 6:

| R170 | `core/tests/terminal_remote.rs::a_remote_terminals_directory_stays_on_its_host` |

## 10. Divergences

- **D5 (security).** Resolved (TERM-0055): R40 refuses every scheme but `http`, `https` and
  `file`. Was: `terminal-follow-link` (R40) asks only for `file:` targets and
  for shown-host mismatches; other schemes go to `browse-url`'s parsing, which this file
  does not bound. What `browse` does with a scheme such as `mailto:` or a custom scheme
  from a program's output is not specified here or tested from a terminal.
- **D8 (code vs comment).** `reported_host` accepts `_` in an OSC 7 host while its comment
  and SEC-0101 say letters, digits, `-` and `.`. R39 follows the code.
- **D9** Resolved: what a daemon says of a session is cleaned before it is shown or names a buffer (R110, R111).
- **D10 (docs).** SEC-0083 says "A new client still falls back to version 2 for an older
  daemon"; the client falls back to 2 and then to 1 (R119).
- **D11** Settled by reading the code: see D27 (R157).
- **D12** Decided (SEC-0113): the relays keep injecting the token, since running one is
  reading the token; a guarded package never runs `edom-ptyd` (§7).

Found on 2026-11-21 against `main` at 3d65a33a:

- **D13 (security, R124).** Resolved (security round 2): the hello is read through a
  `Deadline` that gives each read the time left of one `HELLO_TIMEOUT`.
- **D14 (security, R128).** The writer queues are unbounded `mpsc` channels: the daemon's
  (`terminal/src/ptyd/server.rs:730`, fed at `:791` with replies and `:951` with `Input`) and
  the editor's (`terminal/src/session.rs:1155`). A program that sends queries and never
  reads its input grows the daemon's or the editor's memory without bound.
- **D15 (R129).** Only running sessions are counted (`terminal/src/ptyd/server.rs:661-670`);
  ended sessions nobody saw are kept (`:827`) without limit.
- **D16 (R130).** The summary keeps the program's title and OSC 7 string whole
  (`terminal/src/ptyd/server.rs:649-656`), and `Create` takes any program and directory
  (`:678-688`, `:740`); a `Sessions` answer can then pass `FRAME_LIMIT`, which the client
  refuses, so `terminal-sessions` fails for the whole daemon.
- **D17 (R131).** Resolved (security round 2): `read_frame` grows the body as its bytes
  come (at most 64 KiB ahead).
- **D18** Resolved (leftovers): a listing keeps only sessions whose id is 1 to 64 hex digits and `-` (`is_session_id`, `core/src/terminal/remote.rs`); `core/src/terminal/remote.rs::tests::session_ids_and_what_a_daemon_says_are_held_to_their_form`. A `Created` answer is not checked yet.
- **D19** Resolved (leftovers): a disconnection's reason and a host's `unreachable:` are cleaned with `shown_name(_, 200)` (`shown_why`); `core/src/terminal/remote.rs::tests::session_ids_and_what_a_daemon_says_are_held_to_their_form`.
- **D20** Resolved (leftovers): `read_token` opens the file with `O_NOFOLLOW | O_NONBLOCK`, checks the open file (`fstat`) and reads at most 4096 bytes from it (`terminal/src/ptyd/mod.rs`); `terminal/tests/ptyd.rs::the_socket_is_private_and_the_token_is_read_only_from_a_private_file`.
- **D21** Resolved (leftovers): both relays connect with `ptyd::connect_checked`, the client's checks of R117, before the token is sent (`terminal/src/bin/edom-ptyd.rs`, `terminal/src/ptyd/mux.rs`); `terminal/tests/ptyd.rs::the_relays_connect_only_to_a_checked_socket`.
- **D22 (R140).** `check_private` looks only at the last component
  (`terminal/src/ptyd/mod.rs:114-130`); a `--ptyd-dir` or `$XDG_STATE_HOME` under a
  directory another user may change is accepted.
- **D23 (R143).** A stopping daemon removes its socket and then holds the lock for up to
  1 s while programs are reaped (`terminal/src/ptyd/server.rs:262-269`); a daemon started
  meanwhile exits at once with `Running` (`terminal/src/bin/edom-ptyd.rs:85`), and
  `connect_or_start` starts only once and retries only `NotFound` and `ConnectionRefused`
  (`terminal/src/ptyd/client.rs:310-333`); a hello cut short by the stop is an error. The
  editor then turns sessions off until `set_ptyd` (R60). The editor starts its daemon
  without an idle exit (`core/src/terminal/sessions.rs:272`), so this hits relays (10 s
  idle exit) more than the editor.
- **D24 (security, R145).** `Kill` kills before it looks whether the program ended
  (`terminal/src/ptyd/server.rs:449-452`), and a stop kills every session, ended ones too
  (`:256-259`); `PtyControl::kill` sends `SIGHUP` to the process group of the reaped pid
  (`terminal/src/pty.rs:250-254`), which may by then be another process group of the user.
- **D25 (unsure, R146).** `Kill` stores `killed` then loads `ended`; the reader stores
  `ended` then loads `killed` (`terminal/src/ptyd/server.rs:449-451`, `:824-828`), with
  Release and Acquire only: both may miss the other, leaving a killed session kept as
  ended until it is attached or the daemon stops.
- **D26 (R148).** `create` inserts the session (`terminal/src/ptyd/server.rs:759-761`) before
  starting its threads and returns `?` when the writer thread cannot start (`:770-773`):
  the client is told `Error` while the program runs in a session it does not know of.
- **D27 (R157; was D11).** The daemon's environment is built as the editor's environment
  with the unset names removed and then the command's variables set
  (`core/src/terminal/sessions.rs:325-332`); a local spawn sets them and then removes the
  unset names, and keeps only `PATH`'s absolute entries (`core/src/process.rs:790-797`).
  A daemon terminal's `PATH` keeps relative entries, and a name both set and unset is set.
- **D28 (input never blocks, R159).** Reaching or starting the local daemon
  (`core/src/terminal/sessions.rs:272`, up to 5 s), listing (`:299`), creating (`:351`) and
  attaching with its snapshot and restore (`:371`, up to 30 s) run on the editor's thread.
- **D29 (R160).** `DaemonPty::foreground` waits for `Client::request`'s mutex, which another
  thread's request holds for up to 5 s (15 s remote), and opens a connection with
  `REQUEST_TIMEOUT` when there is none (`terminal/src/ptyd/client.rs:448-451`); only the
  answer is held to 100 ms.
- **D30 (R161).** The ssh configuration is read on the editor's thread with no bound on the
  number of files: each glob lists up to 1000 entries and each may include more, 4 levels
  deep (`core/src/terminal/remote.rs:263-283`, `:298`).
- **D31 (R82, words).** The absolute-path filter applies to whichever shell was found
  first (`terminal/src/ptyd/server.rs:678-685`): a relative `ServerOptions::shell` or
  password-database shell gives `/bin/sh`, not `$SHELL`. R82 says `$SHELL` is the one
  filtered; the code is safer and R82 should follow it.

Third pass (2026-11-22). D20 and D21 checked (`read_token` with `O_NOFOLLOW`,
`connect_checked` in both relays) and hold. D14, D15, D16, D23 to D30 are unchanged in the
code read (`server.rs` accept, idle and create paths).

- **D32 (R165).** Resolved (fourth round): `accept_loop` waits after a failed accept (`AcceptBackoff`, broker D25). As found: `accept_loop` (`terminal/src/ptyd/server.rs:311-316`) continues at once
  after a failed `accept`; out of descriptors, the daemon spins (broker D25).
- **D33 (R166, low).** Serials count from 1 in each run (`next_serial: 1`,
  `core/src/terminal.rs:205`; taken at `:963-964` and given as `EDOM_TERMINAL` at `:972`),
  so after a restart a kept session's shell names a serial another terminal may now have,
  and `edom-edit` from it shows its file in that terminal's window.
- **D34 (R167).** Resolved (fourth round): the daemon's `create` refuses with `edom-ptyd has too many open files` when fewer than 64 descriptors are left below its soft limit, which it raises at start; the editor's program starts (a pty's included) check the same reserve (processes D18). As found: Neither the editor nor the daemon looks at the descriptors left before a
  `Create` (`create`, `terminal/src/ptyd/server.rs:685-760`, the pty made at `:752`); a pty that cannot be opened fails
  the request with the system's error.
- **D35 (R168, fifth pass).** Resolved (remote fixes, 2026-11-22): the relay writes the version the editor asked (`mux_version_asked`); see remote-files D11. As found: The relay writes `edom-ptyd mux 2\n` whatever the editor
  reads (`terminal/src/ptyd/mux.rs:39`), and an edom of before mux 2 accepts only
  `edom-ptyd mux 1\n`: after `edom-ptyd` is updated on a host, an older edom's remote
  terminals there fail to connect ([remote-files D11](remote-files.md)).
- **D36 (R169, fifth pass).** The relay's OPEN handler connects to the daemon, starting
  it when it is gone, on the thread that reads the editor's frames
  (`terminal/src/ptyd/mux.rs:359-368`, `:854-866`): while it waits, every other channel of
  the connection stops ([remote-files D19](remote-files.md)).
- **D37 (R39; [remote-files R161](remote-files.md#R161), R106; fifth pass). A local
  terminal's OSC 7 path is taken unchecked.** Resolved (remote fixes, 2026-11-22): a local terminal's report whose path looks remote is ignored (`Editor::terminal_update`). A remote terminal's directory is still kept as a local path (remote-files R106, D35). As found: `reported_dir` and its use
  (`core/src/terminal.rs:360-388`, `:1715-1721`) set the terminal's directory to any
  absolute path a program prints, including one whose text is a remote name
  (`file:///ssh:attacker.example:/x`); `find-file` in that terminal then starts from it and
  lists it as the owner, connecting to that host (remote-files D33). A remote terminal's
  report is kept as a local path too (`term.dir`), so `find-file` there names a file on this
  machine, not the host (remote-files R106, D35). Found by reading.
- **D38 (R170; D37's second half; sixth pass; serious).** Resolved (round 6, 2026-11-23): a terminal of a host's daemon keeps a remote directory on that host: its OSC 7 becomes a remote name or is ignored, and one opened by host name starts in the host's home as a remote name (remote-files D53). As found: A remote terminal's OSC 7
  directory is still kept as a local path (`Editor::terminal_update`,
  `core/src/terminal.rs:1724-1734`), and since phase 2 `:!`, `terminal-run` and the pickers
  in that terminal run on this machine in a directory of that name (remote-files D53).
  Found by reading.
- **D39 (R173).** A terminal of an `edom-ptyd` that speaks version 3 or older (a daemon
  started by an older edom and still running, or a host's older daemon) never reports a
  password read: the client falls back to version 3 and `reads_secret` is unknown, taken
  as no, so secure event input stays off there (spec/shell/app.md#R113). Restarting the
  daemon (it goes when it has no sessions) or updating the host's binary ends it. A
  remote program run through the exec service (not a terminal of a daemon) is not looked
  at either. Found by reading (2026-11-24).

### Seventh pass (2026-11-24)

D38 holds: a remote terminal's OSC 7 report is taken as a path on its own host or ignored
(`remote_reported_dir`, `core/src/terminal/remote.rs:210-233`, from
`Editor::terminal_update`, `core/src/terminal.rs:1729-1740`), and one opened by host name
starts in the host's home as a remote name (`remote_terminal_dir`, `remote.rs:189-203`).
Its own host is matched by the reported name's first label, which an IP address's first
octet also passes (remote-files D72). A `terminal-run` session on a host outlives
`tramp-cleanup-connection`, whose question counts it as ended (remote-files D71).

### Eighth pass (2026-11-24)

- **D40 (R174; low). A lost link keeps its last password read.** Open (round 8,
  2026-11-24): a test that kills the daemon under a session reading a password sees
  `reads_secret` go false, so D40's path (a host's link dropped with the program alive,
  the buffer kept for the next attach) was not reproduced and nothing was changed. As
  found: `LinkReader::read`
  (`terminal/src/ptyd/client.rs:711-727`) sets `lost` on a `Detached`, a closed or a
  broken stream and leaves `link.secret` as the daemon last said; `reads_secret`
  (`:814-816`) keeps returning it, and the session's polls copy it (`Shared::check_secret`,
  `terminal/src/session.rs:413-419`). A remote terminal whose connection drops while
  `sudo` reads keeps its buffer for the next attach (`terminal_apply` clears `exited`,
  `core/src/terminal.rs:1605-1608`), so `terminal_reads_secret`
  (`core/src/terminal.rs:1157-1162`) stays true and secure event input stays on while that
  buffer is shown with the keyboard (other applications' hot keys and text expanders stop
  working in edom) until the host is reached again. Found by reading.

### Ninth pass (2026-11-24)

D40 rechecked and still open: `LinkReader::read` sets `lost` and leaves `link.secret`
(`terminal/src/ptyd/client.rs:711-728`), and `reads_secret` returns it (`:814-816`). The
round-8 test (`terminal/tests/ptyd.rs::a_lost_link_stops_reporting_a_password_read`) kills
a local daemon, which ends the session's link and its exit with it, so it passes on the
code D40 reads and does not reach a host's link dropped with the program alive.

The daemon's door was read again for a missing field that would let a connection through:
a failing `getpeereid` refuses (`terminal/src/ptyd/server.rs:396-401`), a hello without the
token or with an old version refuses (`:423-449`), the client checks the socket's owner and
its peer before sending the token (`terminal/src/ptyd/client.rs:199-217`), and the relay
checks the local daemon as the client does before passing the token on
(`terminal/src/ptyd/mux.rs:873-882`). An empty program falls back to a login shell that
must be an absolute path, else `/bin/sh` (`server.rs:723-728`). Nothing found.

- **D41 (security rules whose tests do not cross the boundary).** The ptyd rules' tests
  cross the real wire (`terminal/tests/ptyd.rs` starts a daemon and connects to it): R61,
  R66, R68, R117, R125, R164. Not crossed or untested: R150 to R152 (what a program may
  not reach, its replies, trust through OSC 7) are untested; R131, R133 and R134 (what a
  remote daemon sends) are untested; R174's test does not reach its path (D40); R27's
  paste question is checked in the core (`core/tests/terminal.rs`) with a fake program,
  which is the boundary for a paste (the owner's key), so it stands.

### Tenth pass (2026-11-24)

Nothing under `terminal/` changed since the ninth pass. D40 is still open: a link's end
sets `lost` and leaves `secret` (`terminal/src/ptyd/client.rs:720-729`), and
`reads_secret` still returns it (`:813-817`). The daemon's door and the relay were not
changed; D41 stands. The edit server a terminal program reaches through
`EDOM_EDIT_SOCKET` opens what it asks for held (`visit_held`,
`core/src/edit_server.rs:693`), and its forwarded URLs still run `browse-url-new-buffer`
as the owner with the hold kept (`:639-650`, remote-control D16). No new divergence.

### Twelfth pass (2026-11-28)

What a program's output may cause was read again against R150 and R151 for a stranger's
file `cat`ed in a terminal: OSC 52 has no clipboard callback (R8); a title only renames the
buffer, cleaned (R38); OSC 7 sets only the default directory and labels a host (R39, R152,
R154); OSC 9 and 777 only make the terminal waiting (R45, `core/src/terminal.rs:1619`);
OSC 8 opens only by the owner's command and only `http`, `https` and `file` (a `file:`
target asked about; `Browser::follow_link`, `core/src/browse.rs:1207`), which settles the
scheme half of D5; a paste is encoded by libghostty with unsafe control bytes replaced
(`encode_paste`, `terminal/src/sys.rs:2192-2230`). No new path from output to action was
found.

- **D42** Resolved (SEC-0176): `nix/libghostty-vt.nix` builds `-Doptimize=ReleaseSafe`
  and says why; the throughput before and after is in docs/design/measurements.md.
  Was: **(R176; moderate).** libghostty-vt is built with `-Doptimize=ReleaseFast`
  (`nix/libghostty-vt.nix:62`), which turns off Zig's bounds, overflow and `unreachable`
  checks: a parser bug that hostile output reaches is undefined behaviour in edom's
  process (`edom_terminal::Terminal`, `terminal/src/sys.rs`), not a stop. The snapshot
  decoder (`ghostty_snapshot_decoder_decode`, `terminal/src/sys.rs:514-540`) is fed bytes a
  host's daemon chose. `docs/threat-model.md` puts bugs in libghostty out of scope "beyond
  keeping them current", but turning its checks off is edom's choice, not the library's.
  Found by reading.

