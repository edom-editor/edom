# Trust and capabilities

edom runs code from several places: its own, yours, packages you fetch, Elisp libraries,
the programs a project brings (a language server, an `.envrc`), and tools outside edom that
drive it. Each gets what it was given and is meant to get no more. This page says, for
each, what runs, when, and what it may do. The model behind it is in
[the threat model](../threat-model.md), and its limits are at the end of this page.

Every actor is a principal, and they are not alike:

- **You at the keyboard**, and **your own code**: your init files and edom's own Lisp. They
  run with your rights, unguarded.
- **edom's packages**, compiled into edom (`lsp`, `magit`, `envrc` ...): full rights in
  edom's process, each running only its own programs.
- **Libraries you approved**: an Elisp library your init loads with `elisp-package`, or a
  `use-package` package whose content you approved with `approve-library`. They run as
  you, in your own Lisp, once you have approved their exact content; a changed file is
  asked about again.
- **Guarded packages**: every other Lisp or Elisp package, whether `use-package` fetched
  it, it comes from a directory of yours (`#:load-path`) or it was given with
  `--package`. They run in a separate process the operating system confines (the
  sandbox), never in your own Lisp, with an in-process guard inside it as well.
- **The remote-control client**, a tool outside edom that drives it.
- **Web pages**, in WebKit's own sandboxed processes.

A trusted directory is not a principal: it is a separate list of where a project's own code
(a build script, an `.envrc`) may run.

What a principal may do beyond the editor itself (run a program, reach the network, read
files outside the buffers you opened) is a grant. Only you give grants, and only a key you
type answers the question that gives one: code cannot answer for you, a remote client cannot
either.

## What runs when

### At start

edom's core and its own Lisp run first. The application bundle runs the Lisp it was built and
signed with, read-only inside the bundle; a checkout's Lisp runs only with `--dev-lisp`.

### Your init files

Your init files, `~/.edom/*.rkt`, load next. Before loading them edom checks that every file
and every directory up to your home is yours and not writable by others, and refuses the whole
configuration otherwise. It tells you in `*Messages*` which files changed since the last
start. They run with your rights, outside the guard that holds packages: they are fully
trusted, as your shell's startup files are. A file in `#lang racket/base` can run any
program itself, and what they start through edom's own `start-process` starts without a
question, as from your shell:

```racket
;; A command of the init file that runs a program: it is yours, and runs it.
(define-command insert-date #:effect external
  "Insert the date, as date(1) prints it."
  (start-process "/bin/date" #:lines? #t
                 #:on-output (lambda (stream line) (insert line))))
```

Your code holds every program as a whole, whichever of your files asks; only a directory you
have not trusted still holds back a program that would run its code (below). Before 2026-11-26
edom asked once per file, which was a record of what your configuration runs and no barrier
against it, since the same file can start any program without edom.

### edom's own packages

edom's own packages (`lsp`, `magit`, `envrc` ...) are compiled in. Each is a principal of its
own and runs only the programs its manifest lists (`rg` for the pickers, `git` and `jj` for
version control, the language servers) and those its settings name as you set them: `(setopt
edom-helia-executable "...")` names a program, and only you can set such a setting.

### Packages you fetch

Packages you fetch with `use-package` run nothing until you trust them. edom fetches the code,
then asks:

```text
Trust package foo from github:someone/foo at v1.2 = 46f9cab983af (sha256:1a2b3c4d5e6f),
which asks to: run git; ask to reach the network?
```

The trust is in that content hash: `yes` keeps it, `session` holds until edom quits, and an
update with other content is asked about again; going back to content you trusted before is
not. When the package's manifest names dependencies to fetch, you are asked before any of
them is fetched ("Package foo (not trusted yet) names packages to fetch: bar from
github:someone/bar. Fetch them, to be asked whether to trust them all?"): a manifest is its
author's, and its sources could name a repository of yours. They are fetched without ssh
and without your git configuration, and the trust question then names them all. `M-x package-trust` asks again after a no. A trusted package then runs under the
runtime's guard, which is meant to let it read and write files only in its own directory,
reach no network and start no program, except as its `#:grants` declared. The guard is
best-effort (see the end of this page): trust a package as you would code you run
yourself.

```racket
;; A fetched package, and what it may use.
(use-package notes-sync
  #:source "github:someone/notes-sync"
  #:grants (network (process "git") (file "~/notes")))
```

A kind written alone (`network`, `processes`, `files`) means the package may ask, and you
answer each request (`no`, `once`, `always`). One written with its target (`(process
"git")`, `(net "api.example.com")`, `(file "~/notes")`) is given with the trust. A program
may be narrowed to the arguments it is run with: `(process "git" #:args ("status" ...))` lets
the package run `git status` with anything after it, and nothing else; `_` stands for any one
argument and `...`, last, for any further ones. A kind not
declared is refused without asking, whatever was granted before. The runtime checks every
file of the package against the digest you trusted before running it.

A grant to run a program is a grant to run code. `git`, `sh`, `curl`, `ssh`, `env`, an
interpreter or a build tool will run whatever their arguments, configuration or input say,
as you: a package allowed one of them can do anything you can. The question says so:
"magit wants to run git. git can run any program as you. Allow it?" A narrowed grant does not
change that for git (`git status` still reads the repository's configuration), and its
question says "Even so".

### Elisp libraries

Elisp libraries loaded with `elisp-package` run as you once approved (above). An Elisp
package in the sandbox runs under the same guard as the others there. Elisp has one symbol
table for everyone, so the guard holds more there: a guarded library's functions run as it
whoever calls them; it may redefine its own functions and other guarded libraries' (Elisp
packages advise each other), never yours or edom's; it reads your `load-path`, `features`
and `exec-path` as copies and may not change them (but may add its own directory to
`load-path`), and cannot read `process-environment`; a file in its directory is loaded as
it, whoever loads it; and a macro of its, used in your code, expands into its code, run as
it.

### What a guarded package's code may run

Through edom it runs native commands only of a short list that edit the buffer: typing,
deleting, moving, selecting, searching, undo, case and fill, evil's operators and motions,
the prompt's input, its own timers, and the commands that run others (`M-x`, `:`) whose
commands are checked as they run. A command that reads or writes a file (`find-file`,
`save-buffer`, `write-file`, `:w`, `:e`, `:r`) runs only in a directory you granted it, and
you are asked. Any program it makes edom start (the terminal's shell, `:!`, a build) needs
its process grant. It accepts only a prompt it opened, and what that prompt was for runs as
it, even if you press `RET`. This holds for its commands, its hook and timer functions, and
any command of yours it runs.

### A project's code

Programs that run a project's code ask whether you trust the project's directory first: a
language server (rust-analyzer runs build scripts and proc macros), direnv (an `.envrc` is a
shell script), `jj` and `git` (a repository's configuration can name programs), Agda and
helia, LaTeX builds, `:!` and `terminal-run`. The question is "~/src/foo is not trusted:
rust-analyzer would run its build scripts and proc macros. Trusting it lets all of these run
its code: ... Trust it?", with `no`, `yes` (kept) and `session`. Trust is per directory, not
per feature: one `yes`, whatever asked, lets every one of them run that directory's code, and
a feature you were not asked about says so in the echo area the first time it runs there in
a session ("~/src/foo is trusted, so rust-analyzer can run its build scripts and proc
macros").

Trust covers the directory and everything below it, after symbolic links are resolved. When
the directory proposed is wider than the file's project (your home folder because it is a
dotfiles repository, a whole disk, Downloads, Desktop, Documents, a temporary folder, or a
repository holding several projects), the question says so and offers `project`, which
trusts only the nearest project; for the wide ones it is the first answer. A project put
below a trusted directory after you trusted it (a repository cloned into a trusted `~/src`,
an archive unpacked there) is not covered by it: it is asked about on its own the first time
something would run its code, by when its directory was made. Trusting a directory that is
not itself a project says this. Before you delete a trusted directory, untrust it: a
directory made again at the same path is trusted with it.

`M-x trust-directory`, `untrust-directory` and
`list-trusted-directories` manage the list, which is kept in `~/Library/Application
Support/edom/trust`, sealed like the grants, and never filled in for you. A list an older
edom kept plain is taken once and sealed, and edom names its directories in the echo area so
that you can check them; a list that was changed by something other than edom is set aside
(`trust.broken-…`) and trusts nothing.

## What a command may do

Every command declares an effect class, and `describe-key` names it:

| Class | May |
|---|---|
| `pure` | read |
| `local` | change what you see: point, windows, prompts |
| `reversible` | edit buffers, as one undo step |
| `external` | reach outside the editor: files, programs, the network |

A command may run only commands of its class or below, and advice on it is held to its
class; an `external` command run inside one it asked for (`:w` through `:`) is held to it
too. A guarded package's or remote control's code is held to more than its class: see
above, and below. A remote-control client is asked before an `external` command runs (below), and
keyboard macros and agents are meant to be too. Whatever any principal edits is a
transaction of the one undo log, so you can undo what a package or a remote client did as
any edit.

## Grants, kept and taken back

Grants given `always`, and trust given `yes`, are kept in `~/Library/Application
Support/edom/grants`, sealed so that a change made outside edom is not taken. `M-x
list-grants` shows what each principal may run and reach; `M-x revoke-grant` takes a grant
back, and the package is asked about it again the next time. Passwords read with
`read-passwd` are drawn as bullets, kept in no history, and never seen by remote control.

## Remote control

Tools outside edom (`edom-ctl`, a script, an agent) can drive the running edom through a
local socket: open files, run commands, type keys, and, if you let them read, query it,
evaluate Lisp and hear what happens. The `remote-control` package is off until you
declare it, and then its mode listens once you turn it on:

```racket
;; Remote control, for edom-ctl: the package is off until declared, then its mode listens.
(use-package remote-control #:custom (remote-control-grants '(processes)))
(remote-control-mode 1)
;; (setopt remote-control-reads #t)   ; let clients read edom too; off, they only act
```

edom then listens in `$TMPDIR/edom-ctl/`, a directory only you may enter, on `ctl.sock`,
and writes a new random token to `ctl.token` (readable only by you) at every start. Every
request carries the token, and connections from another user are refused. So any program
running as you that can read the token can drive edom; nothing else can. Turning the mode
off, or disabling the package, closes the socket and removes both files.

`edom-ctl` is in the bundle beside edom (`edom.app/Contents/MacOS/edom-ctl`):

```sh
edom-ctl open ~/src/report.md:12   # show a file, at a line, and bring edom forward
edom-ctl run fill-paragraph
edom-ctl keys 'C-x b'
edom-ctl query buffers             # these three only with reads on
edom-ctl eval '(buffer-list)'
edom-ctl watch message prompt      # one JSON line per event, until ^C
```

**Actions only, unless you say so.** With `remote-control-reads` off, the default, nothing
of what is in edom goes back to the client: every query, `eval` and `watch` is refused
(`reads-off`), and `open`, `run` and `keys` say only whether they did it, a failure by its
kind and not its message. What it kills stays in edom's kill ring, off the macOS
pasteboard, and it types nothing into a prompt it did not open. An agent can show you its
work without reading yours; what it can still do is learn about a buffer from whether its
commands succeed (a search does or does not). `remote-control-methods` limits what it may
send at all: `'(open)` lets it only show you files, and the reference has a section on
setting Claude Code up that way. A file it opens starts nothing of its project's (a
language server, an `.envrc`) until you act in the buffer.

What the client may do:

- **Always** (unless `remote-control-methods` leaves a method out): open a file (read as
  `C-x C-f` reads it, without asking, its project's programs held until you act there); run, or type keys for, a `pure` command, a Lisp command that
  is not `external`, and the native commands that only edit the buffer (the list guarded
  packages have); with reads on, query anything and evaluate Lisp in a sandboxed process of
  its own, started the first time a client asks (and never while `eval` is not among the
  methods, the default), which reaches no network or files. A secret
  being typed (a password prompt's input) is never in what a query answers.
- **Asked:** any other native command, an `external` command, a key that would run one, and
  keys typed into a terminal or a web page. edom asks you in the minibuffer, each time: `no`
  or `yes` (this once). The request waits up to 60 seconds. A prompt the client's keys did
  not open it may not accept.
- **Never:** a command that evaluates code as you (`eval-region`, `eval-buffer` and any
  other command that says it evaluates what it is given; its own `eval` runs in its own
  sandboxed process and leaves no commands, keys or hooks behind), change a
  `remote-control-` setting, or answer a question that only you may answer: while one is
  open, it is told `busy`.
- **`remote-control-grants`** adds, while set: `processes` (the Lisp it sends, and the
  commands it runs, may start programs; without it no program starts for the client, even
  with your yes), `network`, `files`, and `external` (run external commands and type into
  terminals without being asked). `external` makes the client nearly you; grant it with
  care.

Every request and what came of it is a line of `*remote-control*`: its kind and size, not
the code, keys or arguments it carried (for `open`, the file). The protocol is
[`docs/reference/remote-control.md`](../reference/remote-control.md).

A question only you may answer (a grant, trust, a package's trust, remote control's)
ignores keys for half a second after it appears, so that keys you were typing for what was
there before do not answer it.

## Limits

- The guard that holds packages and remote control's `eval` is in-process and
  best-effort. Guarded code shares one Racket process, one module registry and one Elisp
  symbol table with your own Lisp; the guard is Racket's security guard and code inspector,
  not an operating-system sandbox. A bug in it, or in edom's runtime, is a way out. Lists
  your Lisp keeps in shared variables (a hook, a keymap, an alist) can still be changed by
  guarded Elisp, and a `(lambda ...)` list left there runs as whoever calls it.
- A PDF a page serves is parsed by PDFKit inside edom's own process (not WebKit's): a bug
  in PDFKit is a bug in edom.
- Trusting a package gives it substantial power, and a process grant for a program that
  runs code is code execution.
- Init files are fully trusted and can run programs directly.

## In short

- Your init files are yours: checked on disk and run with your rights, unguarded.
- A fetched package runs only after you trust its exact content, under a best-effort guard
  that holds it to what it declared.
- A project's code runs only in a directory you trusted.
- A remote client needs the token, reads nothing unless you turn reads on, and asks before
  anything that reaches outside edom.
- `describe-key`, `list-packages`, `list-grants` and `list-trusted-directories` show what is
  allowed, and `revoke-grant`, `untrust-directory` and `package-disable` take it back.
