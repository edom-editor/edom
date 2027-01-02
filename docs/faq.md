# Questions

## Will my Emacs configuration run?

Not today. Since 2026-11-20 edom's Elisp aims to be a superset of the Emacs Lisp Reference
Manual's interface, wherever that can be met without breaking edom's invariants, so that big
Emacs packages run unmodified (decision C-22 in
[`design/decisions/elisp-lite.md`](design/decisions/elisp-lite.md), which revises 0016's
"no general compatibility"). That is the direction, not the state: what runs now is pure
libraries, and the display, windows, the minibuffer, processes, EIEIO and font-lock are
still to come, in the rounds C-22 lists. An `init.el` will not load as it is.

What carries over is the model and the names. The configuration language, `#lang control`,
has `setopt`, `keymap-set`, `add-hook`, `define-minor-mode`, `advice-add`, `use-package` and
Emacs's commands and hooks under the names you know; [guide 3](guide/03-from-emacs.md)
translates an `init.el` line by line. Packages edom has instead of Emacs's (evil, the
minibuffer's completion, magit, majutsu, dired, eglot's kind of client) are written again for
edom, from their documented behaviour, and each has part of the original.

## Then what is the Elisp for?

Today, for libraries, and in time for Emacs's packages. elisp-lite (`lisp/elisp-lite/`) is
an Emacs Lisp in Racket that targets the interface the Emacs Lisp Reference Manual
documents, not GNU Emacs's internals, and has no dependency on GNU Emacs. It loads
libraries unmodified as edom packages:

| Library or suite | Its own tests that pass |
|---|---|
| s.el, dash.el, ht.el, string-inflection, move-text, cond-let | all |
| f.el | 218 of 227 |
| GNU Emacs's seq, map, cl-lib, cl-seq, cl-extra, subr-x suites | 52 of 52, 61 of 62, 42 of 46, 13 of 14, 8 of 9, 44 of 47 |
| compat 30.1 (the Emacs 30 API) | 144 of 212 |
| GNU Emacs 30.1's own suites for buffers, editing, keymaps, the minibuffer, files and the rest | 153 of 1104 |

Pure libraries (strings, lists, hash tables, file names, time, regular expressions, parsing)
run. Packages whose work is the display, windows, the minibuffer or processes do not yet,
and nor does anything built on EIEIO (transient, magit-section). What is not there is said
so: a function edom leaves out is unbound and its error names the reason, rather than
doing nothing. GNU Emacs's own test suites for buffers, editing, keymaps and the rest, and
packages such as markdown-mode, which-key, consult and magit-section, are the measure; the
numbers and how to reproduce them are in [`design/measurements.md`](design/measurements.md).

## How does it compare with other editors?

- **GNU Emacs** runs everywhere and has four decades of packages. edom has a fraction of
  its features, runs Elisp libraries but not yet Emacs's big packages, and has a core that
  keeps input and drawing out of Lisp's reach.
- **Neovim** is a mature, portable, fast modal editor programmed in Lua. edom emulates Vim
  through evil, and adds Emacs's introspection and web pages as buffers.
- **Zed** is a polished, collaborative, GPU-drawn editor in Rust with Wasm extensions.
  edom is far less finished and aims at Emacs's kind of programmability instead.
- **Lem** is an Emacs-like editor written in Common Lisp that runs on several systems.
  edom splits a Rust core from its Lisp and runs only on macOS.
- **Nyxt** is a keyboard-driven web browser programmed in Common Lisp. edom is an editor
  that also shows web pages, with much less of a browser around them.
- **emacs-ng** extends GNU Emacs itself and keeps compatibility with its implementation.
  edom rebuilds the core and aims at the manual's interface instead.

## Why Racket?

Racket is a good place to build languages: `#lang control` and `#lang elisp-lite` are each a
`#lang`, with a reader, a closed set of names and macros, and Elisp's values are plain Racket
values, so the two languages share data with no conversion. Whether Racket also stays the
runtime that runs extensions is meant to be settled by measurement. So far it has held:
see the next question. Guile, which has an Elisp compiler of its own, is the fallback
kept in mind.

The runtime is a child process, not embedded. An experiment embedded Racket CS through its
C API: a round trip in process took 0.4 to 0.5 µs against 47 to 52 µs over the socket, but
embedding brings an exit on an escaping exception, a collector that needs the host's
scheduling and a JIT entitlement on the application. At 50 µs, a round trip is 0.6% of the
8 ms budget ([`experiments/embed-racket.md`](experiments/embed-racket.md)).

## What about garbage collection pauses?

The Lisp runs in its own process, so its collector never stops the editor's thread: keys
and drawing go on during a collection. What a pause can do is make a Lisp command miss its
4 ms budget, so that it finishes in the background.

Measured on 2026-11-19 (Apple M1 Pro, release build, a loaded machine): a fresh runtime made
one collection of 20 to 36 ms in its first hundred or so commands. It now collects once,
right after it starts (decision 0118), and the longest pause during the bench's word
commands is about 1 ms. A command that allocates heavily on purpose (the bench's busy case,
40 ms of allocation per command) still sees pauses of 23 to 34 ms in the runtime, while
native typing in the same run stays at 1.0 ms at the median. Details:
[`design/measurements.md`](design/measurements.md).

## Why the system's web view now, and Servo later?

Full websites need a complete browser engine with JavaScript. Embedding the macOS web view
(WKWebView) was the fastest to build and the best at running real sites (decision 0013):
the page draws in its own native surface, keys come to edom first, and an injected script
in a world of its own mirrors the page into edom's tree. Chromium through CEF would have
mirrored the DOM better but costs about 200 MB and a C++ runtime; Servo, today, breaks
many sites and its Stylo conflicts with edom's.

The costs are accepted and written down: access to a page is asynchronous and second-hand,
pages are not in the undo log, and the web view is macOS only. Servo, which is Rust and can
be forked, is the engine meant for the later phases ([ROADMAP](../ROADMAP.md)), where pages
would share a heap with the Lisp.

## Why only macOS on Apple Silicon?

Because that is what its author uses, and doing one platform well came first. The web view
is WKWebView, the spell checker NSSpellChecker, the clipboard, sharing, Keychain and
signing are macOS's. The parts above the platform glue are kept free of Apple-specific code
(decision WV-0011 says what a Linux web view would have to implement), and the terminal
daemon `edom-ptyd` runs on Linux hosts already, for remote terminals. Nobody is working on
another platform.

## Was this written by AI?

Largely, yes. edom is written with AI coding agents working under its author's direction:
the author decides what to build and how it should behave, and uses the result every
day; agents write most of the code, the tests and the records. What keeps that honest is the method. The tests
are the specification and must pass before work is called done. Every non-obvious choice is
a decision record with its context and the alternatives set aside
([`design/`](design/decisions/index.md)), and every performance claim has a dated
measurement on a named machine. The guides' examples are tests too, so the documents cannot
drift from the code without a test failing.

## Can I use it?

You can build it and try it ([README](../README.md#install)). It is early, it is built
around one person's use, and its Lisp API is about to change in ways that break
configurations; it is not yet something to depend on.
