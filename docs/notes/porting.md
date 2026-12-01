# What the owner uses, and where edom stands on each

Decision 0016: edom builds what its owner uses day to day. (Its "no general Emacs
compatibility" clause is revised by C-22: edom's Elisp now aims to be a superset of the
manual's interface, so that Emacs's packages run unmodified; the native ports below stay
until they do.) This is that list, measured from the owner's Emacs configuration
(`~/.emacs.d/`, about 2,530 lines in 15 modules, surveyed 2026-11-15), in the
order the configuration suggests they matter. "Have" means built and tested here; nothing in
this table has been through daily use.

| # | Capability | In Emacs | In edom |
|---|---|---|---|
| 1 | Modal editing | evil, evil-collection, surround, commentary, lion, indent text objects, undo-tree saved to disk | **Have** the states, motions, operators, counts, text objects, `.`, and since 2026-11-15 surround (`ys` `cs` `ds` `S`), commentary (`gc`), align (`gl` `gL`) and the indent objects (`ii` `ai` and so on), written from the installed packages' sources (EV-0012 to EV-0016); the undo tree shown (`C-x u`, undo-tree's visualizer keys under evil) and saved to disk with each file, read back when the file is visited (`../design/decisions/undo-tree.md`); since the second session one undo tree per buffer as undo-tree has (UT-0003), and `gl /` with an Emacs regular expression (EV-0016). **Missing:** `.` for the visual forms, visualizer selection mode. |
| 2 | Leader key and hints | general (about 150 `SPC` bindings), which-key | **Have** the leader, the panel and the owner's group names. Every key of the configuration, compared and ported where edom has the command: `docs/notes/owner-keys.md` (decision 0027). |
| 3 | Pickers and search | vertico, orderless, marginalia, consult (buffers, project files, ripgrep with preview, lines, imenu, recent files), embark | **Have** the minibuffer with orderless-style matching, `M-x`, buffer switching, find-file, and since 2026-11-15 project files (`SPC SPC`), ripgrep with live results and preview (`SPC ?`, `SPC s d`), line search (`SPC s s`), recent files (`SPC f r`), switch project (`SPC p p`) and a workspace per project (`SPC TAB p`), all matched off the editor's thread (`../design/decisions/pickers.md`); and since the second session preview in the file finder, recent files and find-file, `SPC S-SPC`, imenu by rules per language (`SPC s i`, PICK-0011), and embark's `C-.` actions on files (other window, copy path, delete, rename), buffers, matches and lines with export to a list where `RET` goes to each (PICK-0012). Since 2026-11-18 flex matching ranked by score with picks first (decision 0049) and wgrep as a package with `C-c C-e` exports of every prompt (PICK-0014). **Missing:** narrowing, embark at point. |
| 4 | Terminals in the editor | ghostel with splits, a picker, normal state in the scrollback; where Claude Code and OpenCode run | **Have** (2026-11-15, `../design/decisions/terminal.md`): libghostty-vt state, a pty per terminal, drawn by edom's own GPU pass; insert state passes keys (legacy and Kitty encodings), ESC as ghostel does it, normal state shown with point and the selection, evil operators applied to the command line by the shell (evil-ghostel), prompt jumps, the `SPC t` and `C-c` keys (`C-c w`, `C-c SPC` included), the theme's colours (TERM-0021). The owner uses it. **Missing:** colours in the scrollback. |
| 5 | Workspaces per project | tabspaces on tab-bar, `s-h`/`s-l`, saved across restarts | **Have** workspaces as a row, the keys, session saving. **Missing:** a workspace per project, opened from a project picker. |
| 6 | Windows | `M-h/j/k/l` (was `C-h/j/k/l`), the `C-w` map, winner, golden-ratio | **Have** all but golden-ratio. |
| 7 | Version control | majutsu for jj (moving to it), magit, agent-review | **Have** (2026-11-15, `../design/decisions/vc.md`): the jj log (`SPC g j`) with the graph, bookmarks and the working copy's files and hunks, sections that fold (`TAB`, `z`) and `C-n`/`C-p`, a change's diff (`RET`), describe and commit in a buffer (`C-c C-c`), new, edit, squash, split by files, abandon, rebase `-s`/`-r`/`-b` onto a change picked in the log, bookmarks, push, fetch, undo and redo; a small magit (`SPC g g`): status, stage and unstage files and hunks, discard, commit and amend, push, pull, fetch, log, diffs. Diff lines coloured. **Missing:** blame and annotate, absorb, restore, op log, evolog, conflicts, transient options, agent-review. |
| 8 | Languages | Agda (interactive process, input method, goto-definition), Lean 4 over LSP, Typst over LSP, LaTeX, tree-sitter modes for Rust, Nix and others | **Have** (2026-11-15) tree-sitter highlighting (`../design/decisions/syntax.md`) for Rust, Nix, Agda, Lean 4, Typst, LaTeX, Elisp, Markdown, Racket, Scheme, TOML, JSON, Bash, Python and YAML (all MIT grammars; our own queries for Lean, Typst and LaTeX), reparsed incrementally within 2 ms or on a thread; and an LSP client (`../design/decisions/lsp.md`): diagnostics as ranges with a picker, definition, references, hover, completion after a pause in a popup at point (LSP-0008), rename, format, code actions; tested with rust-analyzer and `lake serve`. Agda over `--interaction-json` (`../design/decisions/agda.md`): load, goals as ranges with their numbers, give, refine, case split, auto, goal type and context, infer and normalise, the information window on the right, `M-.`/`g d`, highlighting over tree-sitter's; agda2-mode's `C-c` keys in Agda buffers; the Agda input method as a trie read from the installed Agda, candidates in the popup; since 2026-11-16 the TeX method's computed rules from the machine's Unicode names (AGDA-0013) and evil-tex in LaTeX buffers (EV-0028, EV-0029). **Missing:** injections, a command to change the language, Lean's infoview, Agda's compile and indentation, AUCTeX's compiling and viewing. |
| 9 | Notes | helia, the owner's own tool, about 40 commands on `SPC r` | **Have** (2026-11-15, `../design/decisions/helia.md`): the 32 `SPC r` commands his config binds, against the daemon's JSON-RPC socket with the CLI as fallback; the entry and todo lists with helia-notes-list-mode's evil keys, tag groups that fold; the reader of rendered entries with links, listings and history; `gd` by helia-xref's rules; `helia serve`, `helia build` and `sync.sh` in buffers; live sync through the replica. Tested with a fake daemon and the real `helia`. **Missing:** inline SVG previews (no images in text), `helia-query` on a region, the other helia-*.el modes (clock, babel, crypt, actions, bullets, fill). |
| 10 | Environment | a long-running daemon with clients, direnv per project, PATH from the shell | **Have** (2026-11-15, `../design/decisions/process.md` PROC-0005) direnv per project: every program the core starts (language servers, terminals, `rg`, jj and git, Lisp's processes) runs in the environment `direnv export json` gives for its directory, computed once off the editor's thread and again when a watched file changes; `envrc` in the mode line. Children without a pty have no controlling terminal, so an ssh passphrase prompt cannot hang (PROC-0006). **Missing:** a daemon with clients; `PATH` from a login shell when started from the Dock. |

Also used: spell checking (jinx; **have** since 2026-11-16 with NSSpellChecker, decision 0030), dired (**have** since 2026-11-15: `SPC d`, evil-collection's
keys, marks, delete, rename, copy, create directory, `../design/decisions/dired.md`; **missing** wdired,
regexp marks, sorting), themes with a key to rotate them, a doom-style mode
line (**have** since 2026-11-15, PICK-0013, without vcs and checkers), continuous page
scrolling, clipboard (have, decision 0015), Org now and then, Tidal for
live-coded music.

## What this says to build next

Three primitives are behind most of the gaps:

1. **Processes.** Running a program, reading what it prints, writing to it, from the core and
   from Lisp, under a capability grant. A first choke point exists (`core/src/process.rs`,
   read-only output, used by the pickers). **Since 2026-11-15** (`../design/decisions/process.md`): piped
   children with stdin, streamed output, environment, kill and exit under a policy hook, and
   Lisp access over protocol version 4. Not yet: ptys from Lisp, signals other than kill. Terminals, ripgrep, version control, language servers,
   Agda and helia all need it. It was out of scope for the MTS and is now the first thing
   missing.
2. **A terminal emulator in a buffer.** Rows 4 and 7, and where the owner's agents run. Needs a
   decision on the emulator (a crate such as `alacritty_terminal`, or libghostty as ghostel
   uses): a heavy dependency, to be asked about.
3. **A language-server client and syntax highlighting.** Row 8. Highlighting is built
   (tree-sitter); the client is not.

Before those, two things need no new primitive and are used constantly: **project files and
ripgrep in the picker** (row 3), and **surround and commentary** (row 1).

## Browsing conveniences worth taking

From Joshua Blais, "Emacs is my browser" (2026-04-20), which uses EWW: a text renderer with no
JavaScript, good by his own count for 85-90% of reading and unusable for logins, video in the
page and applications. It does not meet the owner's bar (decision 0016), but its workflow is
cheap to have on top of a real engine, and the mirror makes some of it nearly free:

| Idea there | In edom |
|---|---|
| Readable mode (`R`): the article without the page around it | **Have** (`g r`, WV-0021): the article written from the mirror into a buffer the editor draws. No pictures. |
| A search prefix: words typed at the URL prompt go to a search engine of one's own | **Have:** words that are not a URL go to the search engine (`set-search-engine`), and a bookmark's keyword before words searches with that bookmark's `%s` URL, as Firefox's keyword bookmarks do (decision 0025). |
| Handlers by kind of link: video sites and `.mp4` to mpv, `.pdf` to a viewer | **Missing.** The owner wants these as modes: a link's kind chooses the mode that opens it (a video mode that hands it to a player, a document mode), the way a file's type chooses a major mode. Wants the process primitive. |
| Send the page to another browser (`&`) | **Missing.** One `open` call. |
| Bookmarks (`a`) | **Have** (decisions 0024, 0025, 0031, 0034): `s-d` sets one on a page, `b` jumps; one flat list, edited in `*Bookmarks*`; Firefox keywords; imported from Zen, Firefox and Emacs (`bookmark-import-zen`, `-firefox`, `-emacs`), exported as browser HTML (`bookmark-export`). |
| Copy the URL, scale the text | **Have** (`y y`; `+`, `-`, `=`). |

Not planned: Org, Magit itself, EIN, anything in the configuration's leftovers list.

## Elisp: what runs under elisp-lite (2026-11-20)

edom's Elisp aims to be a superset of the manual's documented interface (C-22, revising
0016's compatibility clause). Today Elisp libraries load as guarded packages (C-15), and how much of the Elisp people use runs is measured, not
assumed (decision 0105). The target is the Reference Manual's documented interface; a test
that depends on how GNU Emacs is built is out of scope and says why
(`lisp/elisp-lite/out-of-scope.rkt`). Numbers: `docs/design/measurements.md`; reproduce with
`nix develop -c racket lisp/elisp-lite/tools/run-suite.rkt --quiet all` after
`scripts/fetch-elisp.sh`.

| Library or area | Own suite passes | What fails, and why |
|---|---|---|
| s, dash, ht, string-inflection, move-text, cond-let | all | nothing |
| seq.el (Emacs's suite) | all 52 | nothing |
| map.el (Emacs's suite) | 61 of 62 | the error type for a float key into a vector |
| f.el | 218 of 227 | `call-process` (its helper runs `chmod`) and the third-party ert-async |
| cl-lib, cl-seq, cl-extra (Emacs's suites) | 63 of 69 | `cl-symbol-macrolet` shadowed by `cl-letf`; out of scope: byte-compiler and pre-26 struct details |
| subr-x (Emacs's suite) | 44 of 47 | display properties, `ensure-empty-lines`, UTF-16 |
| ts.el (time stamps) | 34 of 39 | three need Org; two are test defects (fail in Emacs too) |
| xr (regexp parser) | 24 of 28 | raw bytes in unibyte strings (`"\x80-\xff"`), `rx`'s `category`, `pp-buffer` |
| yaml.el | 4 of 6 | `thing-at-point`; one parse of an explicit empty key |
| pcase (Emacs's suite) | 9 of 13 | out of scope: tests of the expansion's shape and internals; `pcase-setq` on a mismatched vector |
| compat 30.1 (the Emacs 30 API itself) | 144 of 212 | about 20 display, windows, buttons, widgets, images, colours; buffer features (narrowing, fields, text-property search); minibuffer reading and processes; Emacs's own default key bindings; Unicode names |
| llama | 4 of 24 | 20 out of scope: they compare closures with `equal`, which depends on GNU Emacs's closure objects |
| gv (Emacs's suite) | 3 of 8 | `gv-define-expander` across files (spawns Emacs with `call-process`) |
| orderless (no suite) | loads | its matching runs (`orderless-filter`, highlighting); completion through edom's own pickers |
| GNU Emacs 30.1's gate suites (C-22: buffer, editfns, textprop, marker, search, syntax, fns, data, keymap, minibuf, casefiddle, subr, simple, minibuffer, files, thingatpt, cl-generic, EIEIO) | 153 of 1104 | overlays (most of buffer-tests), syntax scanning, file buffers, EIEIO and cl-generic, the minibuffer; `docs/design/measurements.md` has each |
| rainbow-delimiters, hl-todo, marginalia, cape, avy, expand-region (no suites) | load | what they do at run time needs syntax scanning, windows, overlays or the minibuffer |
| markdown-mode, which-key, consult, embark, transient, magit-section, yasnippet, smartparens (no suites) | do not load | easymenu, button, bookmark, ffap, EIEIO, eldoc, help-mode |

**What this means for someone else's configuration.** Pure Elisp libraries (string, list,
hash, file-name, time, regexp, YAML parsing, completion-style matching) and the language
features they lean on (cl-lib including `cl-defstruct`, `pcase` with `seq`/`map`/
`cl-struct` patterns and `pcase-defmacro`, `seq.el`, `map.el`, `gv` places, `define-inline`,
advice, keymaps as data, symbol shorthands, `named-let`) run. Packages whose job is the
display, windows, the minibuffer or processes do not yet: edom provides those itself (rows 1
to 10 above), and their Emacs APIs come in the rounds C-22 lists; EIEIO-based packages
(transient, magit-section, and so magit) are out until EIEIO is.
