# Decisions: TeX

Same format as `../decisions.md`. Building LaTeX documents and viewing their PDFs, as AUCTeX,
auctex-latexmk and pdf-tools do in Emacs. The owner's configuration
(`~/.emacs.d/tex.el`, read 2026-11-25): AUCTeX for `.tex` files with
`TeX-source-correlate-mode` (SyncTeX), `TeX-master` nil (ask), auctex-latexmk (latexmk as the
default command, `TeX-PDF-mode` inherited), Skim as the viewer through `displayline -b -g`
(forward search with a highlight, the view in the background), `TeX-show-compilation` nil (the
output buffer not shown), evil-tex in `LaTeX-mode`. He asked for "a good way to render and
open latex pdf in edom", then narrowed it: "I want it to update on change, and have the
ability to jump to source location if possible", then "bind keybinds for it, and for
compiling latex from .tex source and for opening the pdf preview". Specifications:
`docs/spec/packages/latex.md`, `docs/spec/web/pdf.md` R121 to R128.

## TEX-0001 A native package `latex` for building and viewing; PDF work in the core

- **Date:** 2026-11-25
- **Context:** compiling runs a program and reads its log; viewing uses edom's existing PDF
  viewer (PDFKit, `core/src/pdf/`). The owner wanted the PDF side to be generic: typst and
  make write PDFs too, and SyncTeX is only where an engine wrote it.
- **Decision:** two halves. The PDF viewer itself follows its file (TEX-0002) and searches
  SyncTeX both ways (TEX-0003), in the core, for any PDF. A native package `latex`
  (`packages/latex`, on by default, programs `latexmk` and `tectonic`) has AUCTeX's commands
  under AUCTeX's names (`TeX-command-master`, `TeX-command-run-all`, `TeX-view`,
  `TeX-kill-job`, `TeX-next-error`, `TeX-previous-error`, `TeX-recenter-output-buffer`,
  `TeX-error-overview`) and pdf-tools' `pdf-sync-forward-search`, on AUCTeX's `C-c` keys in
  a layer of LaTeX buffers that works in every evil state (as agda2-mode's do). The build
  runs latexmk with `-pdf -synctex=1 -interaction=nonstopmode -file-line-error` (what
  auctex-latexmk with `TeX-source-correlate-mode` amounts to), or tectonic.
- **Alternatives:** the build as a Lisp package over `compile` (no log parsing on a thread,
  and the core has no `compilation-mode` yet); a `compile` command and `next-error` in the
  core for every language (larger; later, with `M-g n` shared with the language server's
  diagnostics); running Skim (a second app; the owner asked for edom's viewer).

## TEX-0002 A PDF buffer follows its file: a watcher of its own, a reload in place

- **Date:** 2026-11-25
- **Context:** pdf R5 said PDF buffers take no part in auto-revert. A build writes the PDF
  in place (pdfTeX writes it as it goes) or beside and renames (tectonic, typst); a reload
  that reads a half-written file shows an empty or broken view. The owner keeps his place
  in a document while he edits it.
- **Decision:** a PDF buffer of a file follows it while `global-auto-revert-mode` (on by
  default) or its `auto-revert-mode` is on, Emacs's switches. A thread (`edom-pdf-reload`)
  stats each followed PDF every 250 ms, a quarter of `auto-revert-interval`'s default,
  because a PDF is looked at to see a change at once; a change is taken once the stat has
  stayed the same for 250 ms, the file is at least that old, and it is whole (`%PDF-` at
  the start, `%%EOF` in its last 2 KiB; past 256 MiB, a second's stability). The core asks
  the host to `Reload`; the host reads the new document and swaps it into the same
  `PDFView` within one run-loop turn, keeping display mode, zoom and the clip view's
  origin; a file PDFKit cannot read keeps the old document. The core keeps the cursor and
  puts it back when its page of the new text arrives; `revert-buffer` reloads at once. A
  buffer whose first open failed is opened again when the file changes.
- **Alternatives:** the auto-revert watcher itself (its interval is the owner's and a
  second by default; its reverts are text transactions; a PDF needs a different "settled"
  test); FSEvents or kqueue (a dependency or unsafe code outside the three glue modules,
  for a saving of some stats a second); a second view drawn hidden and swapped in when
  ready (more PDFKit code; kept as the fallback if the swap is seen to flash, pdf §10).

## TEX-0003 SyncTeX parsed by edom, on a thread, bounded; no new dependency

- **Date:** 2026-11-25
- **Context:** backward search (PDF to source) and forward search (source to PDF) need the
  `.synctex.gz` an engine writes. The `synctex` program is part of TeX Live but not of
  tectonic and is not on the owner's Mac; the file is the project's, so untrusted.
- **Decision:** `core/src/pdf/synctex.rs` reads the documented format itself (the records
  edom needs: inputs, sheets, boxes, kerns, glue, math, boundaries; units and offsets as
  `synctex_parser.c` computes them), streaming, on a thread per search, bounded at 64 MiB
  read, 512 MiB unpacked, 64 KiB lines, 65,536 inputs, 2^20 records a page and boxes 4096
  deep. The gzip is inflated with `miniz_oxide`, which the core already uses (direnv's
  watches, the input method's tables): no dependency is added (`flate2` is in Cargo.lock
  through `png` and `ureq`, but not needed). Backward search picks the record just left of
  the point in the smallest line box holding it, as synctex's own does in the usual case.
  pdf-tools' names: `pdf-sync-backward-search` (on `g d` in normal state, a "go to the
  definition" for evil users, and `C-c C-g` in every state; evil-collection binds no
  SyncTeX key) and `pdf-sync-backward-search-mouse` (on Command-click: pdf-tools' `C-mouse-1`
  with macOS's Command for Control, whose click is the secondary click). Forward search puts
  the PDF's cursor on the line and reveals it: the cursor's highlight marks the place, where
  pdf-tools draws an arrow and Skim a red rectangle; `PdfInfo` and the package API (28) give
  `pdf_sync_forward`.
- **Alternatives:** running `synctex view`/`synctex edit` (missing with tectonic and on the
  owner's Mac, a process per click); `flate2` (in the lockfile already, but another direct
  dependency where `miniz_oxide`'s streaming inflate does).

## TEX-0004 Trust and shell escape for builds

- **Date:** 2026-11-25
- **Context:** a build runs the project's code: TeX can read and write files, `\write18`
  runs programs when shell escape is on, and a `latexmkrc` is Perl latexmk runs. AUCTeX lets
  a file's own local variables add `-shell-escape` (`TeX-command-extra-options`).
- **Decision:** a build runs only in a directory the owner trusts (the usual trust question,
  naming latexmkrc; the choke point checks it again with `runs_code_from`). `-shell-escape`
  is passed only for documents in the owner's `latex-shell-escape-directories` (an
  owner-only setting); nothing in the document adds it, and TeX's restricted default holds
  elsewhere. A `TeX-master` a file names must be a `.tex` file within its project, and the
  master is passed as `./NAME`, never as something an option parser could read.
- **Alternatives:** `-no-shell-escape` always (breaks `epstopdf` and minted where the owner
  wants them; the owner's list is the switch); honouring a file's `TeX-command-extra-options`
  (a cloned repository would choose to run programs).
