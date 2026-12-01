# Decision records

Every non-obvious choice in edom is written down when it is made: its context, the decision,
and the alternatives that were set aside. Project-wide records are numbered `0001` on in
[`../decisions.md`](../decisions.md). Records about one area are in a file of their own here,
numbered with that area's prefix, so that work on different areas does not touch the same
file. A record cited as "WV-0006" is in `webview.md`; one cited as "decision 0016" is in
`../decisions.md`.

| Prefix | File | Area |
|---|---|---|
| `0001`, `0002`, ... | [`../decisions.md`](../decisions.md) | Project-wide: toolchain, licence, protocol, packages, Lisp, settings |
| `A-` | [`core.md`](core.md) | The first core: tree, rope, transactions, keymaps |
| `B-` | [`shell.md`](shell.md) | The first shell: rendering stack, key translation, event loop |
| `C-` | [`elisp-lite.md`](elisp-lite.md) | elisp-lite, the Emacs Lisp front end; tier 1 Elisp packages |
| `D-` | [`control-lisp.md`](control-lisp.md) | The control Lisp and the Racket runtime |
| `E` | [`lisp-host.md`](lisp-host.md) | The Lisp host: the child process, deadlines, supervision |
| `F-` | [`bench.md`](bench.md) | The latency bench: what is measured and judged |
| `P3-` | [`protocol-3.md`](protocol-3.md) | Protocol version 3: commands, buffers and elements from Lisp |
| `AGDA-` | [`agda.md`](agda.md) | Agda's interactive mode and input method |
| `BL-` | [`blocker.md`](blocker.md) | The content blocker |
| `BM-` | [`bookmarks.md`](bookmarks.md) | Bookmarks as a package |
| `BR-` | [`browsing.md`](browsing.md) | The built-in HTML and CSS renderer (no scripts) |
| `DIRED-` | [`dired.md`](dired.md) | Directory buffers |
| `EN-` | [`engine.md`](engine.md) | The engine crate (`petra`): scrolling, wrapping, line numbers |
| `EV-` | [`evil.md`](evil.md) | Evil: modal editing |
| `FILES-` | [`files.md`](files.md) | Files and removing buffers |
| `HEL-` | [`helia.md`](helia.md) | Commands for the helia notes tool |
| `LSP-` | [`lsp.md`](lsp.md) | The language-server client |
| `MB-` | [`minibuffer.md`](minibuffer.md) | The minibuffer and completion |
| `OM-` | [`object-model.md`](object-model.md) | The object model: the styled element tree |
| `PICK-` | [`pickers.md`](pickers.md) | Pickers, projects and the first child process |
| `PROC-` | [`process.md`](process.md) | The process primitive |
| `SEC-` | [`security.md`](security.md) | Security: trust, grants, secrets, the web |
| `SYN-` | [`syntax.md`](syntax.md) | Syntax highlighting with tree-sitter |
| `TERM-` | [`terminal.md`](terminal.md) | Terminals on libghostty, and saved sessions |
| `TEX-` | [`tex.md`](tex.md) | LaTeX: building, errors, PDFs that follow their file, SyncTeX |
| `UT-` | [`undo-tree.md`](undo-tree.md) | The undo tree, shown and saved |
| `VC-` | [`vc.md`](vc.md) | Version control: the jj and git porcelains |
| `WV-` | [`webview.md`](webview.md) | Web pages in the system web view (WKWebView) |
| `WK-` | [`which-key.md`](which-key.md) | The which-key panel |
| `WIN-` | [`windows.md`](windows.md) | Windows and frames |
| `WS-` | [`workspaces.md`](workspaces.md) | Workspaces and the mode line |

The measurements the records cite are in [`../measurements.md`](../measurements.md).

## Terms the records use

The records were written as the work was done, and keep the words used at the time.

- **The owner** is the person edom was first built for, who made the calls recorded as the
  owner's and whose daily use set the order of work (decision 0016). In the records about
  security and grants it is also the name of a principal: the person at the keyboard, whose
  init files run with their authority and who alone answers owner-only questions.
- **The project brief** is the document the project started from. Its invariants and its
  plan of phases are now in the README's Design section and in `ROADMAP.md`.
- **Workstreams A to F** are the parallel lines of work of the first two days (core, shell,
  elisp-lite, control Lisp, Lisp host, bench), each with its own file here. **The lead** is
  the session that coordinated them. edom is written largely with AI coding agents under the
  author's direction; the README's "How it is built" says more.
- A record that names a commit predates the repository's public history; the dates are what
  to go by.
