# Roadmap

What comes next, in rough order. Nothing here has a date. The decision records say how
each piece is meant to work once it is designed ([`docs/design/`](docs/design/decisions/index.md)).

## Next: before the first announcement

- **A breaking clean-up of the Lisp API.** Positions 1-based as in Emacs; `message` and
  `format` with Emacs's directives; option names in Emacs's dash style instead of
  `package/name`; minor modes toggled by their `-mode` commands instead of `PACKAGE/on`
  settings; one naming scheme for keymaps, with the old aliases dropped. Configurations
  written today will need changes.
- **One capability broker.** Process, network, file and secret access are checked today in
  several places of the core; they are to go through one broker that every principal
  (packages, pages, remote clients, agents) passes.
- **Packages that extend the editor's lists.** Hooks, faces and mode-line segments that a
  package defines, instead of the fixed lists in the core today.
- **Language servers from Lisp**, instead of the fixed list of servers.
- **More tree-sitter grammars** (JavaScript and TypeScript, Go, C, HTML, CSS, among others).
- **Emacs's editing keys without evil**: the mark and region, word motions, `C-w`, `M-w`
  and the rest, so that `--emacs` is a real choice.
- **The leader and a local leader as settings**, instead of a fixed `SPC`.
- **A fuller control Lisp library**: regular expressions and search, hash tables, timers,
  faces and overlays, file input and output.

## Soon after

- **The terminal and the browser as packages.** Both live in the core today; they are to
  move out behind the package API, as dired, magit and the language-server client already
  have.
- **Lisp commands that overrun their budget** keep losing to the next key typed in their
  buffer (`stale`). Keys typed in that buffer are to wait for the command, for a while, as
  Emacs's would.
- **Measurements still owed**: the windowed keystroke-to-present path, and everything on an
  idle machine (`docs/design/measurements.md`).
- **elisp-lite**: EIEIO, which transient and magit-section need; narrowing and more of
  the buffer's features.
- **Hooks and modes**: `kill-buffer-hook` while the buffer still exists, `:variable` for
  minor modes, process callbacks inside an invoke.
- **Packages outside this repository**: a way to run a package's tests outside the
  repository, and a stable native API.
- **Releases**: continuous integration that runs, and an application bundle that does not
  depend on the Nix store, so that edom can be installed without building it.

## Linux (planned, not started)

edom runs on macOS only for now. Most of it is already portable (winit, the wgpu renderer,
parley, Stylo, libghostty-vt, Racket, tree-sitter); what is not is a thin platform layer.
The plan, in order:

1. **The editor, terminals and Lisp on Linux**, without the browser: a platform layer with
   macOS and Linux sides; fonts through fontconfig, the clipboard on Wayland and X11, the
   Secret Service instead of the Keychain, Hunspell for spelling; Linux in CI.
2. **The browser through WebKitGTK**, the same engine as today's WKWebView. Safari web
   extensions have no WebKitGTK counterpart, so extensions stay macOS-only at first.
3. **The package sandbox on Linux** (Landlock, seccomp and namespaces), with the same
   guarantees the security specs ask of the macOS one.
4. **PDFs without PDFKit** (pdfium) and **packaging** (Flatpak, AppImage, Nix).

## Later phases (not started)

These are the project's direction. None of them has begun.

1. **Web pages in an embedded Servo**, one renderer per site, with the page's nodes in the
   tree; a WebExtensions layer of edom's own starting with the content blocker; a bridge
   over the DevTools protocol for Electron applications.
2. **Pages on a heap shared with the Lisp** (a fork of Servo), and typed lenses over them.
3. **Beyond the application**: an accessibility bridge for native applications, the tree
   exposed as a file system, agents as principals under grants, and a signed package
   registry.

Extensions written in any language that compiles to Wasm, under the same grants as Lisp,
are part of the design and not implemented.
