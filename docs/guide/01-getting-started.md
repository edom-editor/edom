# Getting started

edom is an editor in the line of Emacs: a Rust core holds every buffer, key and edit, and a
Lisp you can read and change runs on top of it. It runs on macOS on Apple Silicon only, as
one application. This page takes you from a checkout to finding your way around.

## Building it

You need a Mac with Apple Silicon, macOS 15.4 or later (the bundle starts on macOS 14, but
web extensions need 15.4, and nothing older has been tried), and Nix with flakes enabled.
The flake brings everything else: Rust, Racket, `just` and libghostty. A release build
takes roughly 9 GB in `target/`, and the first one takes tens of minutes (it compiles
Stylo, wgpu and about 450 crates, and Zig builds libghostty); the Nix store needs a few
GB more.

```sh
git clone https://github.com/edom-editor/edom
cd edom
nix develop              # or `direnv allow`
just fetch-elisp         # dash.el and s.el into third_party/ (GPL, so not in the repository)
just app                 # builds target/edom.app, with the packages
open target/edom.app
```

The packages (magit, dired, the language client, ...) are repositories of their own, put
together by a distribution, `https://github.com/edom-editor/dist`: `just app` clones it into
`distribution/` the first time and builds it with this checkout's crates (`just fetch-dist`
updates it later; `EDOM_DIST=none just app` builds the core alone).

`just app` builds the release binaries and wraps them in a signed application bundle. It
signs with the first "Apple Development" certificate in your keychain, or ad hoc when there
is none (set `EDOM_SIGN_IDENTITY` to choose); with an ad hoc signature macOS asks again for
edom's Keychain item after every build. The bundle runs the `racket` (and `rg`, if one was
on `PATH`) of the shell that built it, from the Nix store, so build it on the machine that
runs it; it is not a bundle to copy to another Mac. Project search (`SPC s p`) needs
ripgrep. The bundle also holds two command-line programs: `edom-edit`, which a terminal
inside edom uses as `EDITOR`, and `edom-ctl`, the remote control client (guide 7).

edom's default Lisp has two example commands written in Elisp over s.el and dash.el, which
is why `just fetch-elisp` comes before the first start: without them edom reports an error
from that file when it starts.

While working on edom itself, `just run` builds and runs the checkout, and `just check` runs
the tests (`CONTRIBUTING.md` has more).

A few options of `edom-shell` (the program inside the bundle; `open target/edom.app --args
OPTION` passes one):

| Option | What |
|---|---|
| `--emacs` | Start with evil (vim-style modal editing) off: Emacs's keys only. It is on by default; `M-x evil-mode` toggles it, and `(evil-mode -1)` in an init file has the same effect as the flag. |
| `--no-init` | Do not load your init file, `~/.edom/init.rkt`. |
| `--no-session` | Do not restore the last session, and do not save this one. |
| `--safe` | Start in safe mode (below). Holding Option while edom launches does the same. |
| `-h` | Every option. |

## The first launch

edom opens one window with a `*scratch*` buffer, in evil's normal state. The bottom line is
the mode line; below it, the echo area says what just happened. `*Messages*` keeps every
line the echo area said, and its first lines say which init file was loaded: with none yet,
`Init: ... (there is no ~/.edom/init.rkt)`. Guide 2 writes one.

Everything you do is a command with a name, and every key runs one. So the first two things
to learn are how to run a command by its name (`M-x`) and how to ask what a key does
(`C-h k`).

## The keys that matter

edom has two sets of keys, as Emacs with evil does. With evil on (the default) keys are
Vim's in normal, insert and visual states, and `SPC` in normal state is the leader: press it
and wait, and a panel lists what can follow. Keys of Emacs that evil does not take (`C-x`,
`C-h`, `M-x`, `C-c`) work in every state. With evil off (`--emacs`, `M-x evil-mode`), all keys
are Emacs's, the mark and region included, and the leader is `C-c SPC`.

### Evil's leader and states

| Key | Where | Command | What |
|---|---|---|---|
| `SPC :` | `leader` | `execute-extended-command` | `M-x`: run a command by name |
| `SPC .` | `leader` | `find-file` | Open a file |
| `SPC SPC` | `leader` | `project-find-file` | Open a file of the current project |
| `SPC ,` | `leader` | `switch-to-buffer` | Switch to a buffer |
| `SPC b d` | `leader` | `kill-current-buffer` | Close this buffer |
| `SPC f s` | `leader` | `save-buffer` | Save |
| `SPC f r` | `leader` | `recent-files` | A file opened before |
| `SPC s s` | `leader` | `search-lines` | Search this buffer's lines |
| `SPC s p` | `leader` | `project-search` | Search the project with ripgrep |
| `SPC w v` | `leader` | `evil-window-vsplit` | Split the window |
| `SPC h k` | `leader` | `describe-key` | What does this key do? |
| `SPC h f` | `leader` | `describe-function` | What is this command? |
| `SPC h v` | `leader` | `describe-variable` | What is this setting? |
| `SPC h m` | `leader` | `describe-mode` | The modes and keys of this buffer |
| `SPC h e` | `leader` | `view-echo-area-messages` | `*Messages*` |
| `SPC q q` | `leader` | `save-buffers-kill-terminal` | Quit, asking about unsaved files |
| `u` | `normal` | `evil-undo` | Undo |
| `C-r` | `normal` | `evil-redo` | Redo |
| `:` | `normal` | `evil-ex` | An ex command: `:w`, `:q`, `:%s/a/b/` |
| `i` | `normal` | `evil-insert` | Insert state; `ESC` goes back to normal |

### Emacs's keys

These are the same with evil on or off, except where evil's states bind the key (`C-r`,
`C-s` and the like in normal state).

| Key | Where | Command | What |
|---|---|---|---|
| `M-x` | `global` | `execute-extended-command` | Run a command by name |
| `C-x C-f` | `global` | `find-file` | Open a file |
| `C-x C-s` | `global` | `save-buffer` | Save |
| `C-x b` | `global` | `switch-to-buffer` | Switch to a buffer |
| `C-x k` | `global` | `kill-buffer` | Kill a buffer |
| `C-x 2` | `global` | `split-window-below` | Split the window |
| `C-x o` | `global` | `other-window` | The next window |
| `C-x 1` | `global` | `delete-other-windows` | Only this window |
| `C-s` | `global` | `search-forward` | Search forward |
| `C-/` | `global` | `undo` | Undo |
| `C-x u` | `global` | `undo-tree-visualize` | The undo tree, to go back to any state |
| `C-g` | `global` | `keyboard-quit` | Stop what is going on, close the prompt |
| `C-x C-c` | `global` | `save-buffers-kill-terminal` | Quit |

`C-g` is the key to remember: it leaves any prompt and stops a command that waits. Right
after a command that started a long job (a package fetch, a `jj` or `git` job), it cancels
the job too.

## The help system

Every key, command, setting, hook and mode can say what it is and where it was defined.

| Key | Where | Command | What it shows |
|---|---|---|---|
| `C-h k` | `global` | `describe-key` | The command a key runs here, its effect class, the file and line that bound it |
| `C-h c` | `global` | `describe-key-briefly` | The same in one line of the echo area |
| `C-h f` | `global` | `describe-function` | A command or a Lisp function: arguments, keys, advice, docstring, source |
| `C-h v` | `global` | `describe-variable` | A setting, a hook or a Lisp variable: type, value, default, where it was set |
| `C-h o` | `global` | `describe-symbol` | Everything a name is, a function and a variable |
| `C-h m` | `global` | `describe-mode` | The buffer's major mode, its minor modes and the keys of each |
| `C-h w` | `global` | `where-is` | Which keys run a command |
| `C-h e` | `global` | `view-echo-area-messages` | `*Messages*` |

They show their answer in `*Help*`, in another window. There `TAB` and `S-TAB` move between
links, `RET` follows one (a file and line opens the source; a name describes it) and `q`
closes the window. A key that is a prefix (`C-x`, `SPC b`) shows the which-key panel instead
of running anything; `C-h k` followed by a whole key sequence describes it.

An effect class is part of every command, and `describe-key` names it: `pure` reads only,
`local` changes what you see (point, windows, prompts), `reversible` edits and can be undone,
`external` reaches outside the editor (files, programs, the network). Guide 7 says what
that is for.

## Finding commands

- `M-x` completes every command's name. Typing narrows the list by words in any order
  (`buf kill` finds `kill-buffer`). Beside each candidate marginalia shows its keys, its
  effect class and the first line of its docstring; `M-A` cycles between more and less.
- `C-h w` names the keys of a command; `C-h m` lists the keys of every mode the buffer is in.
- `M-x list-settings` lists every setting with its value, and lets you change one for the
  session and copy the `setopt` line for your init file.
- `M-x list-packages` lists the packages, edom's own and yours, enabled or not.
- [`docs/reference/keys.md`](../reference/keys.md) lists the keys a fresh edom binds, by where they apply.

edom uses Emacs's names wherever Emacs has a name for the thing, so a command you know from
Emacs is often there under the same name. [Guide 3](03-from-emacs.md) says what is different
and what is missing.

## When something goes wrong

edom keeps what you were doing through its own bugs and crashes:

- **An internal error** (a bug in a command) is caught: the echo area says so and where it
  was logged (`~/Library/Logs/edom/edom-shell.log`, kept under 1 MiB), and edom goes on.
  Saving the session pauses, since what edom holds may be half changed; the mode line says
  `saving paused`. `M-x resume-automatic-saving` goes on; at a quit while it is paused the
  session is written beside the old one (`session.sexp.unsaved-<time>` in `~/Library/
  Application Support/edom`), which is left as it was. `M-x save-buffers-restart-edom`
  saves every buffer and starts edom again.
- **Errors over and over** (five in ten seconds) replace the window's contents with a plain
  notice: `s` saves every buffer and restarts, `c` goes on, `q` quits.
- **A start that did not finish** (edom crashed or hung before it drew its window, or showed
  nothing until you quit it) makes the next start **safe mode**, as do `--safe` and Option
  held at launch. The session is not restored, and not saved over: the echo area and the mode
  line say `safe mode`. `M-x session-restore` brings the session back (and saving goes on);
  `M-x session-restore-workspace` brings back one workspace at a time, to find the one that
  fails. Your init file still loads, unless the last start stopped while loading it.
- **Unsaved changes** to files are auto-saved every 30 seconds without typing, or every 300
  keys (`auto-save-timeout`, `auto-save-interval`; `(setopt auto-save-default #f)` turns it
  off), into `~/Library/Application Support/edom/auto-save/`. After a crash the next start
  says when auto-save data is newer than a file: `M-x recover-session` (or `recover-file`,
  `recover-this-file`) puts it back in the buffer, unsaved, as an edit you can undo.
- **The session file** that cannot be read is moved aside (`session.sexp.broken-<time>`),
  never written over, and the last three versions of it, of the bookmarks and of the grants
  are kept as `.bak.1` to `.bak.3`. A buffer that could not be restored (a disk not
  attached) stays in the session for the next start; `M-x session-forget-unrestored` lets
  it go. Quitting asks first when a buffer without a file is over 256 KiB, since a session
  keeps only its name.

Next: [configuring edom](02-configuring.md).
