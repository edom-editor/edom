# edom 𐤀𐤃𐤌

emacs is a wonderful program, and it is wildly customizable. However,
I was continually frustrated that I could not get a modern web
<!-- throwaway: testing edom-review -->
browser running in emacs. Instead of fighting to hack one in, I
decided to instead experiment with replacing it altogether. 
This project is an experiment looking into how effective current LLMs
can be for willing my ideal software into existence.

edom (short for "editor DOM") is a software enviroment heavily
inspired by emacs but instead written in Rust. 𐤀𐤃𐤌 is edom in Phoenician letters.
It's essentially a clone of emacs with a WebKit browser hacked in. For me, this is ideal,
as I can now hop between both systems while using the same keybinds.
Anecdotally, it has already become my default editor and default browser.

Contributions, and critiques of the design and the interfaces, are welcome. I am unlikely
to be a very active maintainer, though. Above all else, I am aiming to
be a user of edom more than its steward.

Proceed with caution. Everything beyond this point was not written by a human.

## What it is

edom keeps Emacs's model: everything is a buffer, every key runs a named command you can
ask about, and a Lisp can change all of it. Underneath, it differs from Emacs in three ways.

- **Lisp never holds up input.** A Rust core reads keys, edits text and draws on the GPU.
  Lisp runs in a separate Racket process, and each command it runs has a time budget
  (4 ms). A command that overruns goes on in the background while keys keep working.
- **Content is a tree, not flat text.** A buffer is a node of a document tree, and a web
  page shown by the system's web view (WKWebView) is mirrored into the same tree as
  elements: headings, links, paragraphs, form fields.
- **Code acts under explicit authority.** Every command declares an effect class (`pure`,
  `local`, `reversible`, `external`). A package declares the powers it needs (programs,
  files, the network), runs only after you trust its content, and is held to what it
  declared; see [the catch](#the-catch) for how far that goes.

Here is what the tree buys today. This command, from edom's default Lisp
(`lisp/init/page-commands.rkt`), moves to the next heading of a web page:

```racket
(define (page-headings)
  (filter element-start (elements-by-role "heading")))

(define-command page-next-heading
  #:effect external
  "Move to the next heading of the page after the cursor. On a live web page the page scrolls to it."
  (let ([next (first-heading-after (page-headings) (point))])
    (if next
        (go-to-heading next)
        (error "No heading after this place"))))

(keymap-set page-normal "] ]" page-next-heading)
```

`C-h k ] ]` on the page names the command, its effect class and the file and line that
bound it, as for any key in any buffer.

## A look around

Each clip is recorded headless from the app itself; the box at the bottom right shows the
keys pressed.

### What edom is for

**Terminal output into a web form**: a page beside a terminal; the output is selected with
evil, yanked, and pasted into the page's text area through an edom buffer (`C-g`).

![Terminal output into a web form](docs/images/demo/00-combo-1-terminal-to-form.gif)

**Search, edit, write back**: live ripgrep across the project, the results exported to a
buffer, one substitution across files, and every file written back.

![Search, edit and write back](docs/images/demo/00-combo-2-search-edit-write.gif)

**One help everywhere**: `C-h k` on a key in a web page, a terminal and magit, each naming
its command, effect class and source.

![One help everywhere](docs/images/demo/00-combo-3-help-everywhere.gif)

**A workspace per project**: magit and a terminal side by side in a new workspace, then away
and back with everything as it was.

![A workspace per project](docs/images/demo/00-combo-7-project-workspace.gif)

**A package under its grants**: edom asks before it trusts a package and says what it may
run; then its keys work, and help names the package.

![A package under its grants](docs/images/demo/00-combo-package-trust.gif)

### Features one at a time

**Editing**: open a file, change a word with evil, repeat it, undo.

![Editing](docs/images/demo/01-editing.gif)

**Finding**: project files by fuzzy match, then live ripgrep.

![Finding](docs/images/demo/02-finding.gif)

**Help**: what a key does and where it is defined.

![Help](docs/images/demo/03-help.gif)

**Terminals**: a terminal, a split, a second terminal, switching between them.

![Terminals, part 1](docs/images/demo/04-terminals-1.gif)
![Terminals, part 2](docs/images/demo/04-terminals-2.gif)

**Browsing**: link hints, the next heading and `C-h k` on a page's key; a page's text field
edited in an edom buffer with `C-g` and written back.

![Browsing](docs/images/demo/05-browsing-1.gif)
![Editing a form field in a buffer](docs/images/demo/05-browsing-2-form.gif)

**Bookmarks**: pages bookmarked, jumped between by completion, and listed.

![Bookmarks](docs/images/demo/11-bookmarks.gif)

**Git**: magit's status, staging a hunk, the commit menu.

![Git](docs/images/demo/06-git.gif)

**Workspaces**: a new one, a file in it, and back.

![Workspaces](docs/images/demo/07-workspaces.gif)

**Lisp**: a command defined in `*scratch*`, bound to a key, used, and asked about.

![Lisp, part 1](docs/images/demo/08-lisp-1.gif)
![Lisp, part 2](docs/images/demo/08-lisp-2.gif)

**Agda**: Unicode by the input method, loading, goals, case split and filling holes.

![Agda, part 1](docs/images/demo/09-agda-1.gif)
![Agda, part 2](docs/images/demo/09-agda-2.gif)

## What works today

- **Editing**: evil's modal editing (states, operators, counts, text objects, `.`, marks,
  ex commands, surround, commentary, align), or Emacs's keys (`M-x evil-mode`); an undo tree
  saved with each file; which-key; Emacs's help (`C-h k`, `C-h f`, `C-h v`, `C-h m`) with
  the file and line of every definition.
- **Finding things**: a minibuffer with completion in the style of vertico, orderless and
  marginalia; project files, ripgrep search with live results, lines, definitions, recent
  files; embark-like actions and exports.
- **Terminals** on [libghostty](https://ghostty.org)'s terminal state, drawn by edom.
  Programs run in a small daemon, so they survive quitting edom; terminals on other
  machines through ssh.
- **Web pages** in the system web view (WKWebView), with edom's keys first, link hints, a
  content blocker (filter lists fetched at run time), Safari web extensions that other
  applications install (macOS 15.4), and PDFs with a cursor. A small renderer of edom's own
  shows HTML and CSS without scripts, for a page's reader view.
- **Version control**: porcelains for git (after magit) and jj (after majutsu).
- **Languages**: tree-sitter highlighting for 15 languages (Rust, Nix, Agda, Lean 4, Typst,
  LaTeX, Emacs Lisp, Markdown, Racket, Scheme, TOML, JSON, Bash, Python, YAML); a
  language-server client (diagnostics, definition, references, hover, completion, rename,
  format, code actions) in eglot's manner, with defaults for rust-analyzer, tinymist,
  `lake serve`, nil and others, and any server `eglot-server-programs` names; Agda's
  interactive mode.
- **Elisp libraries**, unmodified, through elisp-lite, an Emacs Lisp written in Racket: s.el
  and dash.el pass all of their own tests, f.el 218 of 227, and 456 of 574 tests (79%) of a
  wider corpus including GNU Emacs's suites for seq, map, cl-lib and subr-x
  ([measurements](docs/design/measurements.md)).
- **Packages** in the control Lisp, fetched with `use-package` from git, locked by commit
  and content hash; native packages in Rust over a package API; programs in other
  languages. Most of the features above are packages in repositories of their own,
  collected by a distribution (see [Install](#install)).
- **Remote control**: `edom-ctl` and a local socket guarded by a token, off by default, so
  scripts and tools (an agent showing you its work) can open files in edom, run its
  commands and type into it; reading edom back is a setting of its own, off by default.
- Workspaces, window splits, several frames, and the session restored at the next start.

## The catch

- **Not GNU Emacs.** Your `init.el` will not run. Configuration is a Racket-hosted Lisp,
  `#lang control`, that uses Emacs's names (`setopt`, `keymap-set`, `add-hook`,
  `define-minor-mode`, `use-package`) but is not Elisp. edom's Elisp aims to be a superset
  of what the Emacs Lisp Reference Manual documents, so that Emacs's packages run
  unmodified (decision C-22), but today it runs libraries, not packages that need the
  display, windows or processes. The large packages (magit, evil, vertico and friends) are
  written again for edom for now, and each has only part of the original.
- **macOS on Apple Silicon only**, 15.4 or later for everything to work.
- **Built for one person first.** What exists is what its author uses every day, in the
  order it was needed. Some of that shows: the helia and Agda packages, the languages
  with highlighting, a leader map in Doom's style.
- **Early, and it will break.** edom is a few weeks old. The Lisp API is about to change in
  ways that break configurations (positions, `message` and `format`, option names, keymap
  names). Nothing has been tried by anyone but its author.
- **Source only.** There are no binary releases. You build it with Nix, and the
  application bundle it makes runs programs from your Nix store, so it does not move to
  another Mac.
- **Only some packages are confined.** A Lisp package `use-package` fetches, or a package
  that is a program in another language, runs in a process of its own under macOS's
  Seatbelt sandbox, held to the powers its manifest declares. Native packages in Rust are
  compiled into edom and are not confined at all, and an Elisp library you approve runs
  with your own Lisp under a best-effort guard. Trusting one of those means trusting it
  with your account. [SECURITY.md](SECURITY.md) and [the threat
  model](docs/threat-model.md) say what is and is not defended.

## How it compares

- **GNU Emacs** runs everywhere and has four decades of packages; edom has a fraction of
  its features, runs Elisp libraries but not yet Emacs's big packages, and has a core that
  keeps input and drawing out of Lisp's reach.
- **Neovim** is a mature, portable, fast modal editor programmed in Lua; edom emulates Vim
  through evil, and adds Emacs's introspection and web pages as buffers.
- **Zed** is a polished, collaborative, GPU-drawn editor in Rust with Wasm extensions;
  edom is far less finished and aims at Emacs's kind of programmability instead.
- **Lem** is an Emacs-like editor written entirely in Common Lisp and runs on several
  systems; edom splits a Rust core from its Lisp and runs only on macOS.
- **Nyxt** is a keyboard-driven web browser programmed in Common Lisp; edom is an editor
  that also shows web pages, with much less of a browser around them.
- **emacs-ng** extends GNU Emacs itself (JavaScript, a new renderer) and keeps
  compatibility with its implementation; edom rebuilds the core and aims at the manual's
  interface instead.

## Architecture

```
shell         edom-shell: the macOS window (winit), WKWebView through webview/
  |
petra         engine/: a session and the renderer (wgpu, vello, parley), no window system
  |             uses style/ (Stylo) for pages and themes
lisp-host     starts the Racket process and talks to it  <------>  Racket process:
  |                                                                lisp/runtime,
packages      packages/api; dired, lsp, magit, jj, ... are repos   #lang control,
  |                                                                #lang elisp-lite
core          the tree, text, transactions and undo, keymap layers, commands, grants;
  |             uses syntax/ (tree-sitter) and terminal/ (libghostty-vt)
protocol      the message types of the contract with the Lisp
```

Each line uses the ones below it. The core and the Racket process talk through a versioned
protocol of length-prefixed s-expressions over a Unix socket
([`docs/reference/protocol.md`](docs/reference/protocol.md)).
[`docs/architecture.md`](docs/architecture.md) describes each part.

## Design

edom is built around five invariants. Some hold today; others are goals the code does not
reach yet.

| Invariant | Goal | Today |
|---|---|---|
| One tree | All content is nodes of one tree the core owns. | Buffers, pages edom renders and live web pages (as a mirror) are nodes of the tree; a terminal's screen is mirrored into its buffer's text. The engine draws its own interface (mode line, panels) from a separate tree. |
| One keymap | Every key resolves to a named command, and any key can say what it does here and where it was bound. | Holds. Keys go through keymap layers to named commands, and `describe-key` reports the layer, command, effect class and source. On a web page, keys edom does not bind go to the page. |
| One undo | Every change is a transaction in one log, whoever made it. | Holds for text you edit: keys, the control Lisp, Elisp, native commands and remote control all edit through one log. Not for what a live web page or a terminal's program does to its own buffer, nor for buffers a package draws itself (listings, logs). |
| One capability system | Packages, pages and agents act only through explicit grants. | Commands carry effect classes; programs, the network and files are reached through checks against grants; fetched packages are trusted by content hash. Fetched Lisp packages and packages in other languages run sandboxed (Seatbelt), one principal per connection, held to their manifest's powers. Native packages are trusted wholesale, and agents are not a principal yet (a remote-control client is). |
| Input never blocks | Keys and drawing are native and own the frame budget; extensions run with time budgets and can be preempted. | Keys and drawing are Rust, and Lisp runs in its own process with a budget per command. A Lisp command that overruns is moved to the background, not preempted. Native packages run on the editor's thread, so a slow one does hold up input. |

Packages can be written in the control Lisp, in Rust, or as a program in any language
that speaks the protocol (`api-info` describes it as data); Wasm is planned and not
implemented. The latency target is keystroke-to-pixel under 8 ms at p99 with Lisp in the
loop. The bench measures keystroke-to-submit, the work until a frame is
handed to the GPU, which is a lower bound on keystroke-to-pixel; its last runs passed in
18 of 18 cases on a loaded M1 Pro ([measurements](docs/design/measurements.md)). Every
non-obvious choice is a numbered record in [`docs/design/`](docs/design/decisions/index.md).

## Install

You need:

- a Mac with Apple Silicon and macOS 15.4 or later;
- [Nix](https://nixos.org/download) with flakes enabled;
- roughly 9 GB of disk for the build in `target/`, and a few GB more for the Nix store;
- time: the first build compiles about 450 crates and takes tens of minutes.

Then:

```sh
git clone https://github.com/edom-editor/edom
cd edom
nix develop          # Rust, Racket, just and libghostty, from the flake
just fetch-elisp     # dash.el and s.el (GPL) into third_party/, which git ignores
just app             # clones the packages' distribution, builds and signs target/edom.app
open target/edom.app
```

The packages (magit, dired, the language client, ...) are repositories of their own under
[github.com/edom-editor](https://github.com/edom-editor), put together by the distribution
[`edom-editor/dist`](https://github.com/edom-editor/dist). `just app` clones it into
`distribution/` on the first build and builds it with this checkout's crates; `just
fetch-dist` updates it, and `EDOM_DIST=none just app` builds the core alone.

`just run` builds and runs the core alone from the checkout, without a bundle. The first
window shows `*scratch*` in evil's normal state; `*Messages*` (`C-h e`) says what was loaded. With
no Apple Development certificate in your keychain the bundle is signed ad hoc, and macOS
asks again for edom's Keychain item after each build. Project search needs ripgrep on
`PATH` when you build the bundle. [Guide 1](docs/guide/01-getting-started.md) has the
details and the command-line options.

## The first ten minutes

[Guide 1](docs/guide/01-getting-started.md) is the place to start. Five keys get you around:

| Key | What |
|---|---|
| `SPC` (normal state), then wait | The leader: a panel lists what can follow |
| `M-x` | Run any command by name |
| `C-h k` | Say what a key does here, and where it was bound |
| `C-h m` | The modes of this buffer and the keys of each |
| `C-g` | Leave any prompt, stop what is waiting |

## Configure and extend

`~/.edom/init.rkt` is loaded at every start:

```racket
#lang control
(setopt fill-column 90)
(add-hook 'prog-mode-hook #'display-line-numbers-mode)
(define-command greet "Insert a greeting." (insert "Hello"))
(keymap-set global-map "C-c g" greet)
```

[Guide 2](docs/guide/02-configuring.md) covers settings, keys, hooks, modes, advice and
`use-package`, with a whole configuration to start from. Then: coming from
[Emacs](docs/guide/03-from-emacs.md) or [Neovim](docs/guide/04-from-nvim.md), writing a
package [in Lisp](docs/guide/05-lisp-package.md) or [in Rust](docs/guide/06-native-package.md),
and [trust and capabilities](docs/guide/07-trust.md). The guides' examples are tests. The
references are in [`docs/reference/`](docs/reference/): the
[control Lisp](docs/reference/lisp-api.md), [packages](docs/reference/packages.md),
[default keys](docs/reference/keys.md) and [remote control](docs/reference/remote-control.md).

## How it is built

edom is written almost entirely by AI coding agents, working under my direction; that is
the experiment. The tests are the specification: about 3,200 Rust tests and 600 Racket
tests, headless end-to-end tests that drive keys through the real Lisp runtime, and guides
whose examples are run as tests. Every decision is logged with its context and the alternatives set aside,
and every performance claim has a measurement with its date and machine.

## Status, contributing, security, licence

- [ROADMAP.md](ROADMAP.md): what comes next, and what is planned later.
- [CHANGELOG.md](CHANGELOG.md): what exists so far.
- [CONTRIBUTING.md](CONTRIBUTING.md): building, testing, and the rules for code (no GPL
  material, `unsafe` in three modules only). [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
- [SECURITY.md](SECURITY.md): reporting a vulnerability.
- [docs/faq.md](docs/faq.md): Emacs compatibility, why Racket, why macOS, and more.
- Licence: BSD Zero Clause (`0BSD`); see [LICENSE](LICENSE). dash.el and s.el are GPL and
  are fetched, never committed.
