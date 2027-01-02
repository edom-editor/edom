# Architecture

edom is a Rust program that owns every buffer, key and edit, and a Racket process beside it
that runs the Lisp. This page says what each part does and how they meet. The pages it
links to go into each part; the decision records ([`design/`](design/decisions/index.md))
say why.

## The parts

```
protocol   core   lisp-host        no rendering, no window system
     \      |      /
      petra                 Session + Renderer + Engine; vello, wgpu, parley
      /     |      \
 shell   examples   (other front ends: none yet)
 winit   no window
```

| Crate | Directory | What |
|---|---|---|
| `edom-protocol` | `protocol/` | The message types of the contract between the core and the Lisp, and a small s-expression reader and writer. |
| `edom-core` | `core/` | The editor: the tree, text, transactions and undo, keymap layers, commands, the minibuffer, windows and workspaces, processes and grants, the web page mirror, terminals' buffers. No rendering and no window system. |
| `edom-api` | `packages/api/` | The package API: the facade over the core that native packages use, and all they may use. |
| `edom-remote-control`, `edom-tally` | `packages/remote-control/`, `packages/tally/` | The core's own package (the switch for edom-ctl's socket) and the fixture package of the core's tests (the guide's tally). The other packages are repositories of their own, `~/edom-packages/edom-NAME` (decision 0182). |
| `edom-dist` | `packages/dist/` | What an app is made of: the core's packages and a distribution's list, and `edom_dist::main!`, a distribution's one-line `main`. |
| `edom-lisp-host` | `lisp-host/` | Starts the Racket runtime as a child process, talks the protocol to it, and holds each Lisp command to its deadline. Its `Session` is an editor it is given, with its Lisp. |
| `petra` | `engine/` | The engine: a session and the renderer, turning keys into tree changes and tree state into frames, with no window system. [`engine.md`](engine.md) is its API and what a front end provides. |
| `edom-style` | `style/` | Style resolution with Stylo, behind a safe interface. |
| `edom-syntax` | `syntax/` | tree-sitter grammars, highlight queries and incremental parses. |
| `edom-terminal` | `terminal/` | libghostty-vt's terminal state and ptys, and `edom-ptyd`, the daemon terminals run in ([`terminal-sessions.md`](terminal-sessions.md)). |
| `edom-webview` | `webview/` | The system web view (WKWebView) behind a safe interface. |
| `edom-shell` | `shell/` | The macOS application: a winit window in front of the engine, the web views, and the command-line tools `edom-edit` and `edom-ctl`. |
| | `lisp/` | The Racket side: `runtime/` (the protocol client and the editor's API), `control/` (`#lang control`), `elisp-lite/` (`#lang elisp-lite`), `init/` (edom's own Lisp, loaded at start). |
| `edom-bench` | `bench/` | The latency bench ([`performance.md`](performance.md)). |
| | `tests/integration/` | Headless end-to-end tests through the real Racket runtime. |

`unsafe` is forbidden in the workspace except in three modules that wrap foreign
interfaces, each with a reason at every block: `style/src/glue.rs`, `webview/src/mac.rs` and
`terminal/src/sys.rs`.

## The tree

The core keeps all content in one tree of nodes (`core/src/tree.rs`). A node is the root,
an element (a local name and attributes, as in a DOM) or a text leaf (a rope with property
spans). A buffer is a `document` element holding one text leaf; a page is a `document`
element with the page's elements below it. Every node has an authority:

- **owned**: the core's to change and to undo (buffers, pages edom renders itself);
- **mirrored**: a copy of content that lives elsewhere and may be overwritten from there
  (a live web page, a terminal's screen);
- **bridged**: a stand-in for something outside the application (reserved; nothing uses it
  yet).

A buffer's text is a projection of its document, so a rendered page is searched, yanked and
read by `buffer-substring` as text, and the same node queries (`node-tag`,
`node-children`, `elements-by-role`, ...) read a page and a buffer. A live web page is
mirrored by a script in its own content world that reports a filtered tree (headings,
paragraphs, links, fields, ...) and keeps it current; a thread builds the nodes and the
editor's thread grafts them in (decision WV-0006). The engine draws its own interface (the
mode line, panels) from a separate, detached tree.

## Transactions and undo

Every change to owned content is a batch of operations (`insert`, `delete`, `set-point`,
`set-prop`, node changes) applied atomically as one transaction in one log
(`core/src/txn.rs`), whoever made it: a key, a native command, the control Lisp, Elisp, a
remote-control client. The transactions of one command are one undo step (decision 0005).
Over the one log each buffer has its own undo tree, as Emacs's undo-tree has (UT-0003),
saved with its file. Mirrored content changes outside the log: the page or the terminal's
program owns it.

## Keys and commands

Every key resolves to a named command through keymap layers (`core/src/keymap.rs`). A layer
binds key sequences, has a precedence, and is on everywhere or in some buffers. Evil's
states, the leader, a prompt, a mode, a web page and a terminal each bring layers; a key is
looked up from the highest precedence down, and the first binding wins. The defaults are
listed in [`reference/keys.md`](reference/keys.md).

A command has a name, an effect class, a docstring and the source location of its
definition. The effect classes are ordered: `pure` reads only, `local` changes what you see
(point, windows, prompts), `reversible` edits and can be undone, `external` reaches outside
the editor (files, programs, the network). A command may run only commands of its class or
below. `describe-key` reports the layer, the command, its class and its source.

## The Lisp

The Lisp runtime is a Racket process the host starts (`lisp-host/`). They talk over a Unix
socket in length-prefixed s-expression frames ([`reference/protocol.md`](reference/protocol.md),
version 19). The core sends `invoke` (run a Lisp command, with the buffer, point and prefix
argument), hooks and notifications; the runtime sends batches of edits, queries, and
definitions of commands, keys, settings, hooks and modes. Positions on the wire are 0-based
character offsets.

Each `invoke` has a deadline (4 ms by default). If the command has not finished by then, the
core goes back to reading keys and drawing, marks the command as running in the background,
and keeps serving its requests between frames. Nothing preempts it; a later edit of the
buffer makes its next batch fail as `stale`, and a `cancel` stops it. With edom's own Lisp,
typing and motion send the runtime nothing at all; a hook or advice of yours on them makes
each such key a round trip.

Two languages run on the runtime. `#lang control` (`lisp/control/`) is the configuration
and extension language: Racket's syntax with a closed set of names, Emacs's where Emacs has
one ([`reference/lisp-api.md`](reference/lisp-api.md)). `#lang elisp-lite`
(`lisp/elisp-lite/`) is Emacs Lisp as the Reference Manual documents it, for running
libraries unmodified; its values are Racket values, so the two share data with no
conversion.

## Packages

A package is enabled, disabled and configured by name. Native packages are crates over
`edom-api` compiled into edom; their tests check they use only the facade
(`packages/api/tests/facade.rs`). Lisp packages are fetched with `use-package`, locked by
commit and content hash, and run under a guard in the Racket process that holds them to the
kinds of access they declared ([`reference/packages.md`](reference/packages.md)). A native
package runs on the editor's thread in edom's process; the guard is not a sandbox.

The core calls into packages through events (something happened, which any number hear)
and services (a question, which a package answers), keyed by the type that names each
(decision 0056). The core's are general: a buffer was saved, the default directory of a
buffer that visits no file, whether sessions keep a buffer. A package defines its own the
same way, for the packages built on it (decision 0148): `edom_vc::VcBufferService` is
what `vc` and `magit` say of their buffers, and the core never names it.

What a package adds to what the renderer draws is defined, not listed: faces (decision
0149, Emacs's `defface`), drawn in colours relative to the theme, and the mode line's
segments (decision 0150), each a function that says what to show for a buffer, in which
face, and what a click runs. The core's own features define theirs the same way, so the
renderer knows no package and no feature by name.

## The composition root

The core, the Lisp host and the engine know no package. What runs is put together by the
front end (decision 0151): the shell makes an `Editor`, says what kind of session it is
(`set_noninteractive`, Emacs's `noninteractive`: false for the app, true for a test, a
bench or a scripted run) and where it keeps its files (`set_user_data_dir`, Emacs's
`user-emacs-directory`: `~/Library/Application Support/edom` for the app), reads the trust
file, registers the packages it ships (`edom_packages::register_builtin`), and hands the
editor to a `Session`, which loads the init files into it and then runs `after-init-hook`.
The packages read those facts rather than being configured by name: `lsp` starts servers in
a session the owner sees, the bookmarks and jinx's words are kept in the session's
directory unless a setting says otherwise, and helia finds its program and fetches the
notes' entries after the init files loaded. Tests and the bench are front ends too, each
making the editor it wants.

## Capabilities

Everything the editor reaches outside itself goes through one capability broker
(`core/src/broker.rs`, decision 0147), which the editor owns and a package reads as
`ed.broker()`: the file system (`files()`), the network (`net()`, each request made as a
principal and held to its hosts), programs (`processes()`, after the trust check, the
grants check and the host's policy), the owner's secrets (`secrets()`), the trusted
directories and the grants with the questions about them, and the waker work on another
thread calls when it has a result. Each access is a cheap handle on shared state, so a
thread takes a copy and is held to the same checks. A front end changes what the broker
reaches through (a test's file system, the app's fetcher and Keychain) with the editor's
`set_*` functions.

## Threads and processes

- The **editor's thread** reads keys, runs native commands, applies Lisp's batches, and
  draws. Everything that could take long (directory listings, matching candidates,
  reparsing a large file, parsing a page's mirror, fetching) runs on other threads and is
  applied between frames.
- The **Racket process** runs the Lisp, with a thread per command (decision 0075).
- **`edom-ptyd`** runs terminals' programs, so they outlive edom.
- **WKWebView** runs web pages in WebKit's own processes.

## The invariants, and what holds today

edom is built around five invariants. Some hold; others are goals the code does not reach
yet.

| Invariant | Goal | Today |
|---|---|---|
| One tree | All content is nodes of one tree the core owns. | Buffers, pages edom renders and live web pages (as a mirror) are nodes of the tree; a terminal's screen is mirrored into its buffer's text. The engine draws its own interface (mode line, panels) from a separate tree. |
| One keymap | Every key resolves to a named command, and any key can say what it does here and where it was bound. | Holds. Keys go through keymap layers to named commands, and `describe-key` reports the layer, command, effect class and source. On a web page, keys edom does not bind go to the page. |
| One undo | Every change is a transaction in one log, whoever made it. | Holds for text you edit: keys, the control Lisp, Elisp, native commands and remote control all edit through one log. Not for what a live web page or a terminal's program does to its own buffer, nor for buffers a package draws itself (listings, logs). |
| One capability system | Packages, pages and agents act only through explicit grants. | Commands carry effect classes; programs, the network and files are reached through checks against grants; fetched packages are trusted by content hash. Fetched Lisp packages and packages in other languages run sandboxed (Seatbelt), one principal per connection, held to their manifest's powers. Native packages are trusted wholesale, and agents are not a principal yet (a remote-control client is). |
| Input never blocks | Keys and drawing are native and own the frame budget; extensions run with time budgets and can be preempted. | Keys and drawing are Rust, and Lisp runs in its own process with a budget per command. A Lisp command that overruns is moved to the background, not preempted. Native packages run on the editor's thread, so a slow one does hold up input. |

Packages in any language that compiles to Wasm are planned and not implemented.

## Where to read next

- [`engine.md`](engine.md): the engine's API, for a front end.
- [`performance.md`](performance.md): the frame budget, where time goes, how to measure.
- [`terminal-sessions.md`](terminal-sessions.md): terminals and their daemon.
- [`reference/protocol.md`](reference/protocol.md): the contract, message by message.
- [`design/decisions/index.md`](design/decisions/index.md): the decision records by area.
