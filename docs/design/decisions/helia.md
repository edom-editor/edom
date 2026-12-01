# Decisions: helia, the owner's notes tool

Same format as `../decisions.md`. This is row 9 of `../../notes/porting.md` and step 3 of the plan in
`../../notes/package-survey.md`. The model is the owner's configuration (`~/.emacs.d/helia.el`
and the `SPC r` entries of `keybinds.el`) and the Emacs client that ships beside the `helia`
binary (`share/emacs/site-lisp/`, helia 0.1.0, 0BSD, his own): `helia.el`, `helia-notes.el`,
`helia-view.el`, `helia-daemon.el`, `helia-sync.el`, `helia-xref.el`. Behaviour was read there
and in the helia manual (`docs/manual/cli.md`, `crates/helia-daemon/README.md`); per decision
0018 no code was taken, though as his own 0BSD code it could have been. The response shapes were
checked against a real `helia daemon` on a temporary project.

## HEL-0001 In Rust in the core, not in the control Lisp

*Revised by decision 0039: helia is in Rust, as the package `helia` (`packages/helia`), not
in the core.*

- **Date:** 2026-11-15
- **Context:** `packages.md` estimated 1,200 to 2,000 lines of control Lisp, with JSON kept in
  Rust. Doing it in Lisp would need a socket client in the protocol (a version 5 change while
  other work is on version 4), JSON turned into s-expressions and back for every answer, and
  the list and view buffers driven over the wire. Everything else of this shape in edom (dired,
  the jj and git porcelains, the LSP client) is in the core, with layers that the focus code
  brings in for a kind of buffer.
- **Decision:** Rust, in `packages/helia/src/` (about 6,500 lines with its unit tests): the client, the
  commands, the list buffers, the reader, go to definition, the program buffers and sync. Sync
  on edits runs in Rust after each command (a revision compare per synced buffer), so nothing
  per keystroke reaches Lisp. The commands are ordinary native commands, so the control Lisp
  can still call or rebind them.
- **Alternatives:** the control Lisp over a new protocol request (`socket-open`, `socket-send`,
  JSON as strings): more moving parts for no gain today; elisp-lite running helia.el: needs
  processes, overlays, shr, tabulated-list, timers and buffer-local variables (decision 0018).

## HEL-0002 A Unix-socket client in the network choke point

- **Date:** 2026-11-15
- **Decision:** `core/src/net.rs` gains `NetAccess::connect_rpc(path, waker) -> RpcConnection`:
  JSON-RPC 2.0, one JSON value per line (the daemon's default framing). A thread connects
  (requests made before that queue), a writer thread writes, the reader reads lines, times
  requests out (checked every 50 ms) and pushes `RpcEvent::{Answer, Notification, Closed}`, then
  calls the background waker; `poll_background` hands them on. A connection that could not be
  made answers every request with `RpcErrorKind::Unreachable` (nothing was sent, so falling back
  is safe); one that ends answers with `Closed`. `NetAccess::json_exchange(path, value,
  timeout)` is one line each way, blocking, for worker threads (the sync replica). Both pass
  `check_socket`, which allows everything until grants exist (invariant 4). `serde_json` is
  now a direct dependency of `edom-core` (approved); one existing test needed `Vec::<u64>::new()`
  where `vec![]` became ambiguous.
- **Alternatives:** Content-Length framing (the daemon accepts both; newline is what the Emacs
  client sends); one thread per request (no connection reuse, and the daemon keeps state per
  connection for notifications).

## HEL-0003 Daemon first, the CLI when there is no socket or no connection

- **Date:** 2026-11-15
- **Decision:** A call (`Editor::helia_call(root, method, params, then)`) goes to the daemon at
  `<root>/.helia/daemon.sock` (`set_helia_socket` overrides it) when the socket file exists,
  over a connection kept per socket; otherwise, or when the connection is `Unreachable`, it is
  answered by `helia ARGS` run in the project through the process choke point
  (`ProcessAccess::spawn_as` with `Principal::Core("helia")`, the one addition to
  `process.rs`) on a worker thread. The CLI plans mirror helia.el's: `entries.list` and
  `entry.backlinks` as `helia query ... --json`, `entry.get` as `helia get ID status`,
  `entry.set` as `helia set [--expr]`, `entry.create` as `helia new --kind ... --print-path`;
  `kinds.list` and `entry.render` say that they need a daemon (a kind is then read as free
  text, and `helia-preview` opens the `helia serve` page in edom's browser instead). Errors are
  worded as helia.el words them (`helia-daemon: MESSAGE (CODE)`, `helia: ... failed (STATUS):
  STDERR`) and go to the echo area. Timeout 10 s (`helia-daemon-request-timeout`).
- **Project:** the nearest `helia.toml` (or `forest.toml`) above the buffer's directory, else
  the default root, which the shell sets to `~/notes` (`helia-notes-default-root`);
  `Editor::new()` has none, so no test can reach the real notes.

## HEL-0004 The SPC r commands and their names

- **Date:** 2026-11-15
- **Decision:** The 32 commands the config autoloads, under helia.el's names, on the config's
  keys: `r f` find or create, `r d` go to definition, `r b` backlinks, `r t` new, `r c`
  capture, `r i` insert link or transclusion (`SPC u` first transcludes), `r l` append, `r j`
  daily, `r T` todo here, `r a` agenda, `r q t/p/i/d/a/g/x` the seven list queries, `r q q`
  Datalog query (a `*helia-query-input*` buffer, `C-c C-c` runs it, `C-c C-k` drops it), `r s`
  sync.sh, `r p` preview, `r B` preview in the browser, `r h` add tag, `r u` show or hide
  unlisted, `r D` due date, `r P` priority, `r x` cycle status, `r r` add reference, `r S
  s/k/r/l/b` serve start, stop, restart, status and build. Prompts are edom's minibuffer with
  completion; an entry's candidate is "title  id  kind  :tags" so that any of them matches,
  recently visited first, then newest. Recent entries are kept for the session only (helia.el
  keeps them with savehist). Today's date for the daily note comes from `/etc/localtime`
  (`helia/date.rs` reads the TZif file), since the standard library has no time zones.
- **Not done:** `helia-query` on the active region (it always opens the input buffer);
  `org-read-date` for the due date (a plain `YYYY-MM-DD` prompt).

## HEL-0005 List buffers are section views; grouping by tag folds

- **Date:** 2026-11-15
- **Decision:** `helia-notes-list-mode` and `helia-rows-mode` are read-only buffers written
  without a transaction from `vc::section` sections (VC-0001): a title line with the key hints
  (helia.el's header line), a line of column names, a section per row (columns Due, Status,
  Prio, Kind, Title, ID with tabulated-list's widths; for query rows a column per key of the
  first row). Grouped by tag (`r q t`, `gt`), each tag is a section with its rows inside, so
  `TAB` folds it, in place of tabulated-list's Group column. Rows sort by due date, undated
  last; `s` sorts by the column at point and again the other way. Statuses are coloured with
  existing face names (`number` pending, `function` in progress, `vc-dim` closed), so the
  renderer needed no change. The evil keys are helia-notes.el's: `RET` follows the cell (a tag
  group, status, kind, priority or due date lists the entries sharing it; elsewhere previews
  the entry), `C-RET` source, `o` other window, `p` preview in a window on the right, `t`
  cycle, `gr` refresh, `gt` group, `gu` unlisted, `ft`/`fs` narrow, `s` sort, `q` quit.
  A status change refreshes every list.

## HEL-0006 The reader renders helia's HTML itself

- **Date:** 2026-11-15
- **Context:** helia-view.el renders `entry.render`'s HTML with shr and records the `data-*`
  targets. edom's page machinery would give a real HTML rendering, but it needs the engine's
  parser (none in the core and its tests), and its link following is for URLs.
- **Decision:** `helia/html.rs` turns the HTML helia writes into text: blocks on their own
  lines, list bullets and numbers, headings and code in faces, entities decoded, scripts,
  styles and SVG left out, MathML as its characters. Targets come from the same places as in
  helia-view.el: `a[data-entry]`, `span.helia-tag/status/kind/date/path/author` (an author's
  entry link gives way to the author), `div.helia-def` where nothing inside is followable, any
  absolute link. Listings (tag, author, status, kind, date, backlinks) are made as HTML from
  `query.run` rows and rendered the same way. History per buffer; evil keys `RET`, `C-RET`/`e`,
  `gd`, `TAB`/`S-TAB`, `C-o`/`H`, `L`, `B`, `o`, `gr`, `q`.
- **Not done:** inline SVG previews of math and fragments (`helia-preview.el`): edom cannot put
  an image in a text leaf yet. KaTeX or SVG math in the reader shows as text.

## HEL-0007 Go to definition by helia-xref's rules, without a regexp engine

- **Date:** 2026-11-15
- **Decision:** `gd` in a buffer visiting a `.hel`/`.fx` file (a `helia-mode` layer that the
  focus code brings in for such buffers; `M-.` without evil; `SPC r d` anywhere) resolves what
  helia-xref.el resolves: `@id`, `@id:label`, `@label`, the strings of `helia.link`,
  `helia.transclude`, `#import` and `#export`, and `#let` names here or in imported entries,
  explicit imports before `*`, transitively. The matching is written by hand (no `regex` in the
  core yet). An `@base` entry is shown read-only from `entry.get`'s source. eglot's `helia lsp`
  is not consulted first (no generic LSP fallback chain in edom yet). `.hel` and `.fx` files
  are highlighted as Typst.

## HEL-0008 serve, build and sync.sh in program buffers

- **Date:** 2026-11-15
- **Decision:** `helia serve --port 1313`, `helia build` and `<root>/sync.sh` run with pipes
  through the choke point; two threads read each program's output and error into its buffer
  (`*helia serve*`, `*helia build*`, `*helia-sync*`). Stop kills the server (the handle can
  only kill; Emacs sends SIGINT, and the daemon then removes its socket, which a killed one
  leaves stale, and helia replaces a stale socket at the next start). Restart waits for the
  exit before starting again. Children are killed when the editor is dropped.
- **Not done:** `*helia serve*` is not kept out of the workspace buffer list (no such
  mechanism yet).

## HEL-0009 Sync on edits through the replica, timed off the editor's thread

- **Date:** 2026-11-15
- **Decision:** A file visited under a directory with `.helia/sync/socket` is in sync mode
  (`helia-sync-maybe-enable`, now called whenever a file is visited). After every command the
  editor compares each synced buffer's revision and tells a timing thread; after 0.4 s without
  another edit the thread says so, and the buffer is sent (`{op: "edit", path, base, text}`) on
  a worker; the merged text replaces only what differs, as one transaction, keeping point, and
  becomes the base; the buffer is then unmodified. The same thread reads the synced files every
  0.5 s: a change from another device comes into an unmodified buffer the same way, and with
  unsent typing the buffer is sent so the replica merges. A refusal turns sync mode off; no
  answer says so and leaves the buffer to be saved normally. Unlike Emacs the exchange does not
  block typing: when typing came while the replica merged, both are kept if they touch
  different parts of the text, and the buffer is sent again.
- **Known limit:** typing that overlaps the very part the replica changed during one exchange
  keeps the typed version there. Saving with `:w` writes the file directly rather than going
  through the replica (helia-sync.el pushes on save).
- **Changed by HEL-0014:** sending after a pause is now an option, off by default; a buffer
  is sent on save, and saving goes through the replica.

## HEL-0010 Notes commands ask for trust first, and find helia outside the app's PATH

- **Date:** 2026-11-16
- **Context:** `SPC r t` did not make an entry. Reproduced headlessly against a fake daemon,
  a scripted CLI and a copy of the notes served by the real `helia daemon` (0.1.0). The daemon
  path works: `entry.create` with these parameters made the entry in the copy. Two other paths
  failed. (1) An app opened from the Finder has the `PATH` that `make-app.sh` writes (racket,
  rg, `/usr/bin:/bin:/usr/sbin:/sbin`); `helia` is in `/run/current-system/sw/bin`. With no
  daemon answering, `helia new` could not start, and the only sign was "helia: cannot run
  helia: Cannot run helia: no such program" after both prompts. (2) In an untrusted project the
  title and the kind were read first, then `helia new` was refused and the trust question came
  up; trusting it made nothing, and the owner had to start again.
- **Decision:** Every `SPC r` command that runs helia, and the helia-mode keys, check the
  project's trust before anything else (`wrap_native` around the command). Untrusted, the
  question is asked at once, the echo area says "... is not trusted, so helia does not run
  there: trust it and helia-notes-new goes on", and the command runs again when the owner says
  yes or session; on no it says the command did not run, and later tries fail with the reason.
  The shell looks for `helia` on `PATH`, then in `/run/current-system/sw/bin`,
  `/etc/profiles/per-user/$USER/bin`, `~/.nix-profile/bin`, the default nix profile, Homebrew,
  `/usr/local/bin` and `~/.cargo/bin` (`find_helia`), and runs that path for the CLI and for
  `helia lsp`; `make-app.sh` also puts helia's directory on the bundle's `PATH`. A missing
  program says so plainly ("no `helia' program found on edom's PATH, and no daemon answers").
- **Alternatives:** reading the login shell's `PATH` at start (what the terminals do for their
  shell): slower start and a dependency on the owner's shell configuration, for one program;
  keeping the trust check inside the CLI call: the prompts come before the refusal, as before.

## HEL-0011 The entries are kept per project and fetched again in the background

- **Date:** 2026-11-16
- **Context:** `SPC r f` asked for every entry each time and opened only when they arrived.
  The daemon takes 60 to 100 ms for the owner's 4,510 entries (893 kB of JSON) and over a
  second while it rebuilds, since `entries.list` waits for the project lock; the CLI takes
  3 s (`helia query`, the compiler in-process); then edom made the candidates on its own
  thread (13 to 28 ms in a debug build). Numbers in `../measurements.md`.
- **Decision:** `packages/helia/src/index.rs` keeps each project's entries with their candidate
  text and its lower case, made on a worker thread when a list arrives; the editor's thread
  swaps the finished list in. A picker over all entries (`find`, `insert`, `append`,
  `backlinks`, `preview`, `insert-link`) opens at once on what is kept, or as
  "Entry (loading): " when nothing is kept yet, and takes the new list when it comes, keeping
  what was typed and the selection. An answer given before any list arrived is asked again
  with the same text rather than taken for a new entry's title. When a connection to a
  daemon is opened edom sends `watch.subscribe`; while that holds, the kept list is current and
  is fetched again (in the background) on each `ready` or `rebuilt`. Without a subscription
  (the CLI, an older daemon) each picker fetches again and shows the kept list meanwhile.
  `entry.create`, `entry.set` and saving an entry's file mark it stale. The shell fetches the
  default notes' entries at start when they are trusted, so the first `SPC r f` has them.
- **Alternatives:** refetching only the entries named in `rebuilt`'s `changed`: `entries.list`
  has no filter by path, and a full fetch is off the editor's thread anyway; reading the
  `.hel` files in edom: would duplicate helia's parsing of `helia.meta`; matching candidates
  on a worker (the pickers' dynamic prompts): typing over 4,510 entries costs 0.9 ms a key with
  synthetic titles and 3.5 ms with the owner's (debug build), within the frame budget.

## HEL-0012 helia-mode and `helia lsp`

- **Date:** 2026-11-16
- **Context:** the owner asked for "a helia mode with lsp like we do in emacs". In Emacs,
  `.hel` and `.fx` files are in `helia-mode`, derived from `typst-ts-mode`, with keys on
  `C-c` (helia.el), and helia-complete.el starts eglot with `helia lsp`.
- **Decision:** a buffer visiting an entry shows `Helia` in its mode line, keeps Typst
  highlighting (tree-sitter Typst, already used for entries), and has helia.el's
  `helia-mode-map` in every state: `C-c C-n` helia-notes-new, `C-c C-f` helia-notes-find,
  `C-c C-q` helia-query, `C-c C-s` helia-notes-cycle-status, `C-c C-p` helia-preview, `C-c C-l`
  helia-insert-link (new: `@id` of an entry chosen), `C-c C-b` helia-backlinks, `C-c C-t`
  helia-notes-agenda, besides `M-.` and `g d` (HEL-0007). `helia-new` asks for the kind before
  the title and `helia-todos` shows pending todos by due date: `helia-notes-new` and the agenda
  are the nearest edom has. The LSP table gets `helia lsp` for `hel` and `fx`, rooted at the
  nearest `helia.toml` (or `forest.toml`); like every server it starts only in a trusted root.
  `set_helia_executable` also sets the server's program. helia's own go to definition keeps
  `M-.` and `g d` in entries (its layer is above the client's), as helia-xref.el is first
  among the xref backends in Emacs.
- **Not done:** `M-q` (`fill-paragraph`: edom has none), helia-bullets-mode, auto-fill, the
  fragment previews on `C-c C-x`, actions.

## HEL-0013 `helia-fetch-pdf`: a reference's PDF after it was added

- **Date:** 2026-11-17
- **Context:** `helia ref add` fetches an open-access PDF only when it imports a reference;
  there is no command to fetch one later, and a paywalled paper (an ACM DOI) gets none.
- **Decision:** `helia-fetch-pdf` (trust-gated like the other notes commands) works on the
  `.hel` buffer's entry, the list row at point, or one picked. It reads the entry with
  `entry.get` (the CLI fallback is `helia get ID`, which prints JSON, asked for with
  `all: true`; the daemon ignores the extra parameter) and refuses anything not of kind
  `reference`; an entry whose `pdf` asset exists is left alone without a prefix argument.
  On a worker thread, through the network choke point as the principal `helia` held to a
  host list (`NetPrincipal::CoreHosts`: `arxiv.org`, `api.openalex.org`,
  `api.semanticscholar.org`, `api.unpaywall.org`, `doi.org` and names under them; a host
  an answer names is added for that run; never a host on this machine or the local network,
  never `file:`), it tries: arXiv (`eprint`, `arxiv`, an arXiv URL or DOI) at
  `https://arxiv.org/pdf/ID`; OpenAlex's `best_oa_location`, `locations` and `oa_url`;
  Semantic Scholar's `openAccessPdf`; Unpaywall, only with an address
  (`set_helia_unpaywall_email`, else the project's `[references] unpaywall-email`); then the
  DOI landing page, a PDF itself or its `citation_pdf_url`. An aggregator whose title does
  not agree with the entry's is passed over (helia checks the PDF's text with pdftotext;
  edom checks the API's title). A PDF is taken when `%PDF-` is in its first kilobyte, its
  type is not text, HTML or JSON, and it is at most 100 MB. User-Agent `edom`; nothing of
  the owner's is sent.
- **Where it goes:** as `ref add` writes it: `<first [project] assets>/<[references]
  pdf-dir>/<id>.pdf` (`assets/pdfs/<id>.pdf` in the owner's notes), written atomically; a
  valid PDF already there is taken as it is. The field is set with `entry.set` (`helia set
  --expr ID pdf 'helia.asset("pdfs/<id>.pdf")'`), the form existing references have. helia's
  own store copy (`ref add` also puts the bytes in `.store`) is not made; `helia build`
  reads the asset from the file. The echo area names the source and the file, and the file
  opens in a PDF buffer as `helia-open-pdf` opens it (amended 2026-11-18; it was shown by
  opening its source URL in a page before). If the owner has gone to another buffer while the
  fetch ran (the current buffer is no longer the one the command ran in, or the armed page),
  the PDF buffer is made without taking the window and the message ends `in buffer NAME
  (C-x b NAME)`.
- **Paywalled:** with no open-access copy the DOI page (or the entry's `url`) opens in a
  page of the default profile, where the owner's logins are, and the page is armed
  (WV-0053): the next PDF it shows is checked the same way, moved into place and set as the
  field, and it opens in a PDF buffer as above (the page is not asked to load it again). Something that is not a PDF is refused and the page
  stays armed. The echo area says what was tried and that `helia-fetch-pdf-cancel` stops
  waiting.
- **Keys:** none. helia.el has no PDF command or key, so helia-mode gets none; the owner's
  leader keys are moving into his Lisp configuration.
- **Tests:** `packages/helia/tests/helia_pdf.rs` (MemNet, a scripted CLI, a temporary project):
  arXiv, OpenAlex, `citation_pdf_url`, nothing found and an armed page, the capture writing
  the file and setting the field, a non-PDF refused, the size limit, a refused trust, local
  hosts and `file:` refused, Unpaywall only with an address, the PDF buffer opened and not
  taking the window after the owner moved on; unit tests in
  `packages/helia/src/pdf.rs` and `core/src/net.rs`.

## HEL-0014 A synced buffer is sent on save, not after a pause

- **Date:** 2026-11-17
- **Context:** With HEL-0009 a buffer in a synced tree was sent to the replica 0.4 s after
  the last edit, which wrote the file and marked the buffer saved: the owner found that it
  "autosaves within seconds" and did not want it.
- **Decision (the owner's choice):** a synced buffer is sent only when it is saved. Every save
  goes through `save_buffer` (`save-buffer`/`SPC f s`, `:w`, `:up`, `:wq`, `:x`, `:wall`,
  `:wqall`, `helia-sync-push`, the edit server's and agda's saves), which in sync mode sends
  `{op: "edit", path, base, text}` on a worker instead of writing; the buffer stays modified
  until then. While the save is out the buffer counts as saved, so `:wq` and killing it do not
  ask, and a quit waits (at most the 5 s timeout) for the answer before it is given to the
  host (`Editor::take_requests`). The merge comes back as one transaction keeping point, then
  the buffer is saved and the usual after-save work runs (undo history, LSP `didSave`, the
  helia index). Typing during the exchange stays unsaved and is kept beside the merge when
  apart. No socket, no answer or a refusal: the file is written directly, and the echo area
  says `helia sync: the replica is not answering; saved NAME directly` (a refusal also turns
  sync mode off); a buffer killed meanwhile has what was sent written. A failed write marks
  the buffer modified again.
- **Other devices:** the file is still read every 0.5 s. A change comes into an unmodified
  buffer as before (one undo step, point kept). With unsaved edits it is no longer sent to
  the replica (which would have saved them): when the change and the edits are apart the
  buffer gets both, stays modified and is based on the new file, so the save sends both;
  where they overlap the buffer keeps the edits, says `saving merges the two`, and the
  replica merges them at the save against the old base. Nothing typed is lost either way.
  This differs from helia-sync.el, which pushes unsent typing when the file changes.
- **Option:** `(set-helia-sync-live #t)` in the init file (`(set-helia-sync-live #t 400)`
  with the pause in milliseconds; the core command `set-helia-sync-live` takes "on"/"off"
  and the milliseconds) brings back HEL-0009's behaviour: sent after the pause, and a change
  meeting unsent typing is sent for the replica to merge. Off by default.
  **Amended 2026-11-18 (decision 0054):** the package's settings `sync-live` (bool) and
  `sync-idle` (milliseconds, 400): `(setopt helia/sync-live #t)`. The command
  `set-helia-sync-live` is gone; the settings outlive disabling and enabling the package.
- **Known limit:** a caller that saves and at once reads the file (Agda's load) would read
  the text from before the save in a synced tree; synced trees hold notes, not Agda files.
- **Alternatives:** a synchronous exchange on save, as helia-sync.el does (simple, and `:wq`
  needs no waiting, but a stuck replica would block input for up to 5 s, invariant 5);
  writing the file directly on save and letting the replica notice (loses the three-way
  merge with the base).
- **Tests:** `packages/helia/tests/helia.rs`: typing sends nothing and does not save, saving sends and
  saves (`:w` and `save-buffer`), a quit waits for the save, another device's change into an
  unmodified buffer as one undo step and beside unsaved edits (apart and overlapping), the
  replica down on save, and the live option on and off; `control-test.rkt` for the Lisp
  setting.

## HEL-0015 `helia-open-pdf` on `SPC r P`

- **Date:** 2026-11-17
- **Decision:** `helia-open-pdf` (trust-gated) finds its entry as `helia-fetch-pdf` does (the
  `.hel` buffer's, the list row at point, or one picked) and reads it with `entry.get`. A `pdf`
  asset (a name such as `pdfs/x.pdf`, or helia's `{name, missing}`) is the file under the
  project's first asset directory (`[project] assets`), opened with `open_file`, so it shows
  in a PDF buffer (WV-0054) and an existing one is switched to. A name with `..` or a root is
  refused. Without an existing asset, a `pdf-url` field or a `pdf` that is an `http(s)` URL
  opens in a page of the default profile. Otherwise the echo area says there is no PDF (or
  that the file is not there) and that `helia-fetch-pdf` looks for one.
- **Key:** `SPC r P`, the owner's choice, in `~/dotfiles/edom/keys.rkt` ("open PDF"). It
  was `helia-notes-set-priority`, which now has no key in edom (`M-x`). Emacs has no command
  to open an entry's PDF, so `keybinds.el` keeps `SPC r P` as set priority (`docs/notes/owner-keys.md`
  marks the row `different`).
- **Tests:** `packages/helia/tests/helia_pdf.rs`: an asset opens a PDF buffer and the same one again, no
  PDF and a missing file say to fetch one, a `pdf-url` and a URL `pdf` open a page, an asset
  outside the asset directory is refused; a unit test of the fields in `pdf.rs`.

## HEL-0016 The header is edited in the buffer: add-tag, set-visibility

- **Date:** 2026-11-18
- **Context:** the owner reported that `helia-notes-add-tag` deleted an entry's other tags
  and was slow. **Cause:** it read the entry's tags from the kept entry list and wrote the
  list back with `entry.set` as a whole tuple. Without a daemon the list comes from the CLI's
  `entries.list` program (`entry, title, kind`), which has no tags, so every entry looked
  untagged and `tags` became the one new tag; with a daemon, an unlisted entry
  (`agent-authored`, `draft`...) is left out of the list and lost its tags the same way.
  Slow: the prompt waited for a fresh list (the CLI's `helia query`, 1.1 s on a copy of the
  owner's 4,347 entries), then `helia set` (1.0 s), then the buffer was reverted, and a
  modified buffer was not reverted at all, so saving it would undo the change.
- **Decision:** `packages/helia/src/header.rs` reads `#helia.meta(...)` as Typst arguments
  (strings, content blocks in which quotes and parentheses are text, raw text, comments), in
  every shape the owner's entries have (fields on one line or several, 2 or 4 blanks,
  `tags : (...)`, `("x",)`, `)` after the last field). `helia-notes-add-tag` appends the tag
  to the `tags` tuple (a line of its own when the tuple has one item per line), adds
  `tags: ("x",)` in the header's own layout when there is none, and says
  `helia: already tagged x` when the entry has it. One transaction on the entry's buffer;
  nothing asked of helia. From a list row the entry's file is visited, edited, saved if it
  had no unsaved changes, and closed again if it was not open. The tags it completes over
  are a query of their own (`?T -: tag ?X ?T`, through the daemon or the CLI) kept per
  project; the prompt opens at once on what is kept ("Tag (loading): " the first time) and
  takes the fresh list when it arrives. Kept tags go stale after a tag is added.
- **`helia-notes-set-visibility`** (`SPC r v v`): a picker of `public shared collab private
  agent` (helia's `visibility_le` order in the owner's `helia.toml`: public < shared <
  collab < private, agent below private only; helia's built-in `draft` is not offered),
  the current level first and marked `current`. It rewrites or adds `visibility:` the same
  way. `helia-notes-visibility-public` (and `-shared`, `-collab`, `-private`, `-agent`) set
  a level directly: `SPC r v p/s/c/P/a`, with `SPC r v` labelled "visibility", in the
  owner's keys.
- **Measured** (debug build, machine busy): before, 1.1 s from `SPC r h` to the prompt and
  2.1 s to the change on disk (CLI, `../measurements.md`); after, 2 ms to the prompt and 3 ms
  for the edit (fake daemon, `add_tag_appends_to_the_header_in_the_buffer_keeping_the_others`).
- **Alternatives:** keeping `entry.set` with the tags from `entry.get` (still a round trip
  and a revert per tag, and a modified buffer still loses); adding tags to the CLI's
  `entries.list` program (one row per tag, and still the unlisted entries).

## HEL-0017 `helia-format-buffer`

- **Date:** 2026-11-18
- **Decision:** one transaction (only the changed span replaced), point on the same
  character: the header one `key: value,` per line, two blanks in, `)` alone (left as
  written when it has a comment or a positional argument); every line indented by Typst's
  rule (decision 0044, the same as `=` and `indent-region`); trailing blanks removed; runs of
  blank lines made one, and the file ends with one newline. Lines inside raw text, strings,
  block comments and math are not touched at all, trailing blanks included. Values are kept
  as written. `SPC r =` in the owner's keys. Formatting on save is not done; it could be an
  `after-save`-style hook later if the owner wants it. No typstyle (no new dependency).
- **Tested on copies of the owner's 4,347 entries** (`EDOM_FORMAT_ENTRIES`, in
  `format.rs`): formatting is idempotent on all of them. Re-indenting alone changes 30; each
  was looked at: headers with 4-blank fields, multi-line tag tuples aligned under their
  `(`, a link's text over lines indented by hand, hanging `+` continuations in two macro
  files, and a function body at the depth of its `_ => {` in one lecture. No clean entry
  changes.

## HEL-0018 `helia-notes-insert` also links URLs

- **Date:** 2026-11-18
- **Decision:** `SPC r i` keeps linking (`@id`) or transcluding an entry, and also inserts
  `#link("URL")[text]`. The URL is one typed into the picker (http or https, matching no
  entry) or the clipboard's (kill ring head), offered first as `URL link (clipboard)`. The
  text is the visual selection, which the link replaces, or is asked for ("Link text: ",
  empty: plain `#link("URL")`). A bare URL at point, or a selection that is a URL, becomes
  `#link("URL")[]` in place with point between the brackets in insert state. An entry picked
  with a selection becomes `#helia.link("id")[selection]`. Quotes and backslashes in the URL
  are escaped, and `]` in the text. One transaction each; no page is fetched for a title.
  Text that is neither an entry nor a URL is refused. Which-key label "insert link (entry /
  URL)".

## HEL-0019 New entries name their author

- **Date:** 2026-11-18
- **Decision:** every command that makes an entry from a kind's template (`helia-notes-new`,
  `-capture`, `-daily`, `-todo-here`, through `entry.create`) passes an `author` field,
  which helia writes into the header as it writes other fields. The author is the project's
  `[project] author` in `helia.toml` (helia's own setting, which also fills `$AUTHOR`), else
  the helia package's `author` setting (the owner's `init.rkt`:
  `(package-set 'helia 'author "me")`, as his entries spell it), else the login
  name. A field the command gives already is kept. **Not** `helia-notes-add-reference`:
  `helia ref add` makes a reference whose `author` is the paper's authors, fetched with its
  metadata; setting it to the owner would make the citation wrong.

## HEL-0020 Preview in the browser starts the server

- **Date:** 2026-11-18
- **Decision:** `helia-notes-preview-browser` (`SPC r B`) first tries `helia serve`'s port
  (`http://127.0.0.1:PORT/`, any HTTP answer counts) on a worker. When it answers the page
  opens at once. Otherwise it starts `helia serve` as `helia-notes-serve-start` does (unless
  edom runs one that has not answered yet), says "helia: starting the notes server...", and
  a worker tries the port every 200 ms; the page opens when it answers. It gives up, saying
  so, after 30 s or as soon as the server's process ends. Nothing waits on the input thread.
  The probe is a `CoreOrigin` fetch held to that one local origin.

## HEL-0021 An entry edom creates is searchable at once

- **Date:** 2026-11-20
- **Context:** after `entry.create`, the index was only marked stale. The next `SPC r f`
  fetched `entries.list` again, but the daemon indexes a new file on its own time, so the
  list often came back without it and the new note could not be found until a later
  `rebuilt`.
- **Decision:** the created entry (its id, title, kind and path from the reply) is put first
  in the project's index at once, shown in a picker open over it, and kept as pending: each
  list that arrives without it keeps it first, and the first list that has it takes over.
- **Alternatives:** waiting for the daemon's `rebuilt` before showing the picker (a delay
  each time); asking the daemon to index synchronously (a change to helia).

## HEL-0022 helia's answers and runs are bounded in the package

- **Date:** 2026-11-21
- **Context:** the spec's hardening pass (`docs/spec/packages/helia.md`, Divergences 1, 2,
  11 to 14, 16 to 18) found a CLI run with no output or time limit, positional arguments
  that helia could read as options, pages rendered on the editor's thread at any size,
  unbounded histories and program buffers, a killed build's output reaching the next one,
  and a replica exchange whose timeout was per read.
- **Decision:** a CLI run reads at most 64 MiB and is killed after 120 s by a watchdog
  thread; every argument from the owner or an entry (ids, values, titles, kinds, queries,
  `ref add`'s input) that begins with `-` is refused before anything runs, since helia
  does not yet take `--`. A page's HTML over 8 MiB is refused and the rest rendered on a
  worker; back and forward keep 100 pages each; program buffers keep their last 4 MiB of
  characters, and only a job's current run writes to its buffer. A link's text escapes `\`,
  `[` and `]`. Go-to-definition keeps each entry's source once asked for the whole search
  and asks for at most 64. The sync pointer must name an absolute path; a synced file that
  cannot be read within 8 MiB is not synced; the package waits for the replica at most
  5 s in all, on a thread of its own.
- **Alternatives:** passing `--` before positional arguments (helia's parser does not
  accept it everywhere yet); bounding the replica's answer line and total time in
  `core/src/net.rs` (`json_exchange`), which is the better home and is left to a core
  change, the package's deadline staying as a second guard; keeping `[` unescaped in link
  text (an unbalanced one can still close the block early).

## HEL-0023 helia serve may let pages write the notes

- **Date:** 2026-11-25
- **Context:** the notes' todo dashboard (a widget) marks todos done and sets their dates
  through `helia serve`'s `/api`, which helia answers with writes only under
  `--allow-edit`. The package started the server read-only, so every edit from a page was
  only queued.
- **Decision:** a setting `helia-serve-allow-edit`, off by default and the owner's alone to
  set, adds `--allow-edit` to `helia serve`. helia itself still answers writes only for
  loopback hosts and origins, so the tailnet proxy of the same port stays read-only.
- **Alternatives:** always passing `--allow-edit` (a page in the notes could then write
  them without the owner having chosen it); a `[serve]` key in `helia.toml` (a change to
  helia, and the tree, which other devices sync, would decide it for every editor).
