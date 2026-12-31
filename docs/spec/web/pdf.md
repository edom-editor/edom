# PDF buffers

Written from the code as of 2026-11-21: `core/src/pdf/mod.rs`, `core/src/pdf/text.rs`,
`webview/src/pdf.rs`, the PDF views in `webview/src/mac.rs`, the PDF part of
`shell/src/web.rs`, and the places that hand off to PDF buffers (`core/src/files.rs`,
`core/src/evil/ex.rs`, `core/src/mode_line.rs`, `core/src/pickers/mod.rs`,
`engine/src/view.rs`, `engine/src/engine/clicks.rs`). Decisions: WV-0054, WV-0060, WV-0061,
WV-0063, WV-0064, WIN-0017, SEC-0099, SEC-0101 (`docs/design/decisions/`). Following the
file and SyncTeX (R5 revised, R121 to R128, 2026-11-25): `core/src/pdf/reload.rs`,
`core/src/pdf/sync.rs`, `core/src/pdf/synctex.rs`, `pdf_reload` in `webview/src/mac.rs`;
TEX-0002, TEX-0003 (`docs/design/decisions/tex.md`).

## 1. Scope

This part covers:

- PDF buffers: read-only buffers that show a PDF document, made from a file or from a PDF
  a web page navigated to.
- The core's text model of a PDF: lines, words and paragraphs made from the characters and
  boxes the host extracts.
- The cursor, the visual selection, copying, search, pages, links and the outline, all in
  the core.
- The two queues between the core and the host's PDF view: `PdfCommand` and `PdfEvent`.
- The macOS host's PDF view (PDFKit's `PDFView`): what it shows, what it reports, and the
  budget it reads text within.
- Saving a copy of a PDF.

It does not cover:

- Downloads in general, and capturing a page's next PDF (`web_capture_pdf`,
  `web-save-next-pdf`, WV-0053). See `spec/web/browser.md`.
- Sharing a PDF (WV-0056) and helia's use of `on_next_pdf` (HEL-0013).
- Placing native views in windows (WV-0023, WIN-0017), beyond the PDF-specific rules here.
- PDFs shown inside a web page by WebKit's own viewer (WV-0044). Those happen only when the
  host has no PDF directory.

## 2. Terms

- **PDF buffer**: a buffer `b` for which `Editor::is_pdf(b)` holds. Its major mode is
  `pdf-view-mode`.
- **Source**: what a PDF buffer shows. It is `PdfSource::File(path)` for a file of the
  owner's. It is `PdfSource::Download { url, path, page, profile }` for a file the host
  downloaded for a web page, where `page` is the page buffer to go back to (or none) and
  `profile` is that page's web profile.
- **Host**: the front end that owns the PDF views (the shell's `WebHost`). A *headless*
  editor has no host. Tests act as the host.
- **Page index**: a page's number counted from 0. **Page number**: counted from 1, as the
  user types and sees it.
- **Position** (`PdfPos { page, index }`): a page index, plus an index into that page's
  text in characters (Unicode scalar values), counted from 0.
- **Range** (`PdfRange { page, start, end }`): the characters `start..end` of one page,
  in characters, with `end` excluded.
- **Page coordinates**: points (1/72 inch) from the page's bottom-left corner, with y going
  up.
- **Box**: a character's rectangle `(x, y, width, height)` in page coordinates. A box is
  *empty* when `width <= 0` and `height <= 0`.
- **Line**: a run of characters of one page that the text model treats as one line of
  text (R12). **Document line**: a line's index among all lines of the pages that have
  arrived, in page order.
- **Paragraph start**: a line marked as starting a paragraph (R14, R15).
- **Viewport**: what the view last reported as being in view. It is the page index and y
  at the view's top edge, and the same at its bottom edge (`PdfViewport`).
- **Visual selection**: an anchor position plus a kind (`Char`, `Line` or `Block`).
- **Layers**: `pdf` (every input state), `pdf/normal`, `pdf/visual` and `pdf/emacs` (evil
  off). Each has precedence `WEB_PRECEDENCE` (360). `pdf-view-mode-map` is an alias of
  `pdf`.

## 3. Interface

### Commands

Every command below needs the current buffer to be a PDF buffer. In any other buffer it
fails with `pdf-error` "This buffer does not show a PDF". The one exception is
`pdf-view-midnight-mode`.

A *count* is the prefix argument, clamped to 1..=100000, and 1 without a prefix
argument.

Key columns:

- **N/V** lists keys bound in both `pdf/normal` and `pdf/visual`.
- **N** lists keys in `pdf/normal` only, and **V** keys in `pdf/visual` only.
- **E** lists keys in `pdf/emacs`.
- **all** lists keys in `pdf`.

The effect class of every command is `local`, except `pdf-follow-link` and
`pdf-save-as`, which are `external` (R74).

| Command | Keys | Contract |
|---|---|---|
| `pdf-forward-char` / `pdf-backward-char` | N/V `l` `<right>` / `h` `<left>`; E `C-f` `<right>` / `C-b` `<left>` | Moves `count` characters along the line. Stops at the line's last or first character (R20). |
| `pdf-next-line` / `pdf-previous-line` | N/V `j` `<down>` / `k` `<up>`; E `C-n` `<down>` / `C-p` `<up>` | Moves `count` document lines, keeping the goal x (R21). |
| `pdf-forward-word`, `pdf-forward-WORD` | N/V `w`, `W`; E `M-f` (word only) | Moves to the start of the next word, `count` times (R22). |
| `pdf-backward-word`, `pdf-backward-WORD` | N/V `b`, `B`; E `M-b` (word only) | Moves to the start of this word or the one before (R22). |
| `pdf-forward-word-end`, `pdf-forward-WORD-end` | N/V `e`, `E` | Moves to the end of this word or the next one (R22). |
| `pdf-beginning-of-line` | N/V `0` `<home>`; E `C-a` `<home>` | Moves to the line's first character. |
| `pdf-first-non-blank` | N/V `^` | Moves to the line's first character that is not blank. |
| `pdf-end-of-line` | N/V `$` `<end>`; E `C-e` `<end>` | Moves to the line's last character. |
| `pdf-goto-first` | N/V `g g`; E `M-<` | Moves to the first non-blank character of the document. With a prefix argument `p`, it goes to the start of page number `max(p,1)` instead (R23). |
| `pdf-goto-last` | N/V `G`; E `M->` | Moves to the first non-blank character of the last document line. With a prefix argument it behaves as `pdf-goto-first` does (R23). |
| `pdf-forward-paragraph` | N/V `}`; E `M-}` | Moves to the next paragraph start. In visual state it moves to the paragraph's end instead (R24). |
| `pdf-backward-paragraph` | N/V `{`; E `M-{` | Moves to this paragraph's start, or the start of the one before (R24). |
| `pdf-window-top` / `-middle` / `-bottom` | N/V `H` / `M` / `L` | Moves to a line in view (R25). |
| `pdf-scroll-half-down` / `-half-up` | N/V `C-d` / `C-u` | Scrolls ±0.5 × count screens (R26). |
| `pdf-scroll-page-down` / `-page-up` | N/V `C-f` `<next>` / `C-b` `<prior>`; E `C-v` `<next>` / `M-v` `<prior>` | Scrolls ±1 × count screens (R26). |
| `pdf-next-page` / `pdf-previous-page` | N `J` / `K`; E `n` / `p` | Goes to page number `top + 1 ± count`, where `top` is the page index in view (R27). |
| `pdf-goto-page` | N `g p`; E `M-g g` | Goes to a page (R28). |
| `pdf-visual`, `pdf-visual-line`, `pdf-visual-block` | `pdf-visual`: N/V `v`, E `C-SPC`. `pdf-visual-line`: N/V `V`. `pdf-visual-block`: N/V `C-v` | Starts, changes or ends a visual selection (R30). |
| `pdf-visual-end` | V `ESC` `C-g`; E `C-g` | Ends the selection (R31). |
| `pdf-copy` | V `y`; all `s-c`; E `M-w` | Copies the selection to the kill ring and ends it (R32). |
| `pdf-visual-exchange` | V `o`; E `C-x C-x` | Swaps the anchor and the cursor (R33). |
| `pdf-search` / `pdf-search-backward` | N/V `/` / `?`; E `C-s` / `C-r` | Searches for a string argument, or prompts "PDF search: " / "PDF search backward: " with history `pdf-search` (R35–R39). |
| `pdf-search-next` / `pdf-search-previous` | N/V `n` / `N` | Repeats the last search, the same way or the other way (R38). |
| `pdf-search-clear` | N `ESC` | Removes the matches (R39). |
| `pdf-zoom-in` / `pdf-zoom-out` | N `+` / `-`; all `s-=` / `s--` | Steps the zoom (R42). |
| `pdf-fit-width` | N `=`; all `s-0` | Fits pages to the view's width (R43). |
| `pdf-toggle-continuous` | N `S` | Switches between continuous layout and one page at a time (R44). |
| `pdf-view-midnight-mode` | N `g m`; E `C-c C-r m` | Toggles midnight mode for every PDF. With a prefix argument, midnight follows the theme again (R45). This command works in any buffer. |
| `pdf-follow-link` | N `RET`; E `RET` | Follows the link under the cursor (R47–R50). |
| `pdf-back` | N `C-o`; all `M-<left>`; E `l` | Goes back to the page the PDF came from (R55). |
| `pdf-save-as` | none | Writes a copy of the PDF's file (R60–R62, R71). |
| `pdf-sync-backward-search` | N `g d`; all `C-c C-g` | Visits the source line that made the text at the cursor (SyncTeX, R125). |
| `pdf-sync-backward-search-mouse` | Command-click on the view (an event, not a key) | Visits the source line that made the place last Command-clicked (R125). |

Commands from elsewhere that act on a PDF buffer:

- `imenu` (`M-g i`) offers the outline (R51).
- The ex line `:N`, `:$`, `:w FILE`, `:write`, `:sav` and `:saveas` (R29, R60).
- A click on the mode line's position runs `pdf-goto-page` (R64), and one on its zoom
  runs `pdf-fit-width` (R72).
- `revert-buffer` shows the file as it is now (R122).
- `auto-revert-mode` and `global-auto-revert-mode` say whether a PDF buffer follows its
  file (R121).
- The latex package's `TeX-view` and `pdf-sync-forward-search` run a forward search from
  a LaTeX buffer (`spec/packages/latex.md`, R126 here).

### Rust API (`edom_core`, re-exported by the engine)

- `Editor::is_pdf(b)`, `pdf_buffers()` (sorted by id), and `native_surfaces()` (web pages
  and PDF buffers, sorted).
- `Editor::pdf_info(b) -> Option<PdfInfo>`. It returns the source, the page count, the
  pages arrived, the page in view, the cursor, the selection's text, the zoom, the scale,
  whether the layout is continuous, whether the document opened, the failure message and
  the match count.
- `Editor::pdf_cursor_char(b)`, `pdf_mode_line(b)`, `pdf_zoom_line(b)`,
  `pdf_selection(b) -> Option<Vec<PdfRange>>`.
- `Editor::pdf_goto_page(b, page_number)` and `pdf_save_as(b, path, replace)` (R61, R71).
- `Editor::set_pdf_midnight(Option<bool>)` and `pdf_midnight()`.
- `Editor::take_pdf_commands() -> Vec<PdfCommand>` (host side, R6) and
  `Editor::pdf_event(b, PdfEvent)` (host side, R7).
- `Editor::pdf_arrived(page, url, path) -> Option<BufferId>` (R52).
- `Editor::on_next_pdf(page, hook)` and `pdf_hook_waiting(page)` (R53).
- `is_pdf_path(path)`. It holds when the path's extension is `pdf`, compared without
  regard to ASCII case.
- `edom_webview::pdf::{is_pdf_response, download_name, utf16_offsets, hides_text,
  is_line_break}` (R67–R69, R73).
- `Editor::pdf_follows_file(b)` and `pdf_check_files_now() -> bool` (R121; the second for
  tests and a host that wants an answer at once).
- `Editor::pdf_sync_backward(b, page, x, y)` (page coordinates) and
  `pdf_sync_forward(b, file, line)` (R125, R126); `edom_api::Ed::pdf_sync_forward`,
  `is_pdf` and `pdf_info` for packages (package API 28).
- `edom_core::pdf::synctex::{synctex_beside, read_synctex, backward, forward}` and the
  bounds `SYNCTEX_*` (R124, R127).
- `PdfInfo` also has `sync_pending` (a forward search's place waits, R126) and
  `reloading` (reloads unanswered, R122).

`PdfCommand` takes these forms:

- `Open { buffer, path }`
- `Close { buffer, delete: Option<path> }`; `buffer` 0 names no view (R75)
- `Show { buffer, cursor: Option<PdfPos>, selection, matches, reveal }`
- `Scroll { buffer, screens: f64 }`
- `Zoom { buffer, percent: Option<u32> }`
- `Layout { buffer, continuous }`
- `Style { buffer, style: PdfStyle { midnight, cursor, selection, matched, background } }`.
  The colours are `0xRRGGBB`.
- `Reload { buffer, path }`: the file was rewritten (R122).

`PdfReveal` is one of `Nothing`, `Cursor`, or `Page { page, y: Option<f32> }`.

`PdfEvent` takes these forms:

- `Opened { pages, outline, title }`
- `Page { index, text: PdfPageText }`
- `Failed { message }`
- `Viewport(PdfViewport)`
- `Scale(percent)`
- `Click { page, x, y }`, with `x` and `y` in page coordinates
- `Selected { start, end }`, both positions included
- `Link { url }`
- `SyncClick { page, x, y }`: a click with the Command key held (R125)

`PdfPageText` has these fields:

- `text`: the page's characters in reading order, line breaks included.
- `boxes`: one box per character of `text`, by character.
- `width` and `height`, in points.
- `links`, each a rectangle and a target: `Url(String)` or `Page { page, y }`.

### Settings and hooks

None of their own. Midnight mode is held in memory only (R45). The core's
`global-auto-revert-mode` (on by default) and `auto-revert-mode` decide whether a PDF
buffer follows its file (R121), as they do for text buffers (`spec/core/files.md`).

## 4. Behaviour

### Making and removing PDF buffers

- **R1.** Visiting a path makes or finds a PDF buffer instead of a text buffer when two
  things hold: `is_pdf_path` holds for the path, and the file system reports metadata for
  it. This covers `find-file`, dired, bookmarks, opening from the system, and anything
  that goes through `visit_path_in`. The PDF buffer is found or made for the canonical
  path. A `.pdf` path with no file there falls through to an ordinary new (empty) text
  buffer.
- **R2.** `pdf_visit` returns the existing PDF buffer whose source is `File(path)` for the
  same path. Otherwise it needs the path to be a regular file. If it is something else, it
  fails with `pdf-error` "<path> is not a regular file", the path abbreviated. If the
  metadata cannot be read, it fails with the file system's message.
- **R3.** A new PDF buffer is made as follows:
  - It is named after the file's name, made unique with `<N>`.
  - It is read-only and visits no file. `save-buffer` on it fails and the PDF is never
    written.
  - Its major mode is `pdf-view-mode` ("PDFView"), which derives from `special-mode` and
    is not prose.
  - Its text is empty.
  - The cursor is at `{page 0, index 0}`, there is no goal x, no selection and no
    matches.
  - Zoom is fit-to-width (`None`), the layout is continuous, and nothing is to be
    revealed.
  - `PdfCommand::Open { buffer, path }` is queued.
- **R4.** Killing a PDF buffer does three things:
  - It drops any `on_next_pdf` hook registered for that buffer id.
  - It removes the document.
  - It queues `Close { buffer, delete }`. `delete` is the downloaded file for a `Download`
    source, and `None` for a `File` source.
- **R5.** (Revised 2026-11-25, TEX-0002; it said PDF buffers do not take part in
  `auto-revert`.) A PDF buffer of a `File` source follows its file as R121 to R123 say; one
  of a `Download` source never changes. Control-Lisp evaluation refuses
  them ("only text buffers are evaluated").

### The host queues

- **R6.** `take_pdf_commands` returns, in order, every command queued since the last call,
  and builds them like this:
  1. First, for each PDF buffer in id order, it computes the style. The style holds
     `midnight` (R45) and the theme palette's `cursor`, `selection`, `match_background`
     and `background`. If the style differs from the one last sent to that buffer, a
     `Style` command is queued for it.
  2. Then, for each buffer marked to be shown again, in id order, it queues one `Show`
     with these fields:
     - `cursor`: the cursor, or `None` while no line of text has arrived.
     - `selection`: the selection's ranges (R30), or none.
     - `matches`: the current matches.
     - `reveal`: the buffer's pending reveal, which is then reset to `Nothing`.
  3. Finally it empties the queue.
- **R7.** `pdf_event` on a buffer that is not a PDF buffer does nothing. Otherwise:
  - **`Opened`**: the document becomes open with `pages` empty pages, the outline and the
    title. A title that is blank after trimming counts as none. The buffer is marked to
    be shown.
  - **`Page`**: the page's text is taken in (R11).
    - If no line existed before, the cursor goes to the document start (R23).
    - Otherwise the cursor is put back on a valid character (R19).
    - The buffer is marked to be shown.
    - Once every page has arrived, the buffer's text is rebuilt (R18).
  - **`Failed`**: the message is kept, and the mode line shows `unreadable`. If the buffer
    is current, the echo area says "Cannot show the PDF: <message>".
  - **`Viewport`**: kept, then R16 applies.
  - **`Scale(p)`**: the view's scale becomes `p` percent.
  - **`Click`**: R40. **`Selected`**: R41.
  - **`Link`**: the URL is followed as R48–R50 say, with empty link text. An error is
    put in the echo area.
- **R75.** Buffer id 0 is the tree's root (`Tree::ROOT`) and never a buffer. A
  `Close { buffer: 0, delete }` names no view: the host destroys nothing and only removes
  `delete` (R68). The core queues it for a downloaded PDF that gets no buffer (R52).
- **R8.** Pages may arrive in any order and any number of times. A page index at or past
  the page count grows the document to that size. Until a page arrives it contributes no
  lines. (Revised by R77: growth is refused.)

### The text model

- **R9.** A page's characters are Unicode scalar values. If fewer boxes than characters
  are given, the missing ones are empty boxes, and extra boxes are dropped.
- **R10.** These characters are line breaks: U+000A, U+000D, U+2028, U+2029 and U+000C.
  A line break ends the current line and belongs to no line.
- **R11.** Within a page, a new line starts before character *i* when *i* has a non-empty
  box, the line so far has a previous non-empty box `last`, and either:
  - the centre y of *i*'s box lies outside the line's box, extended up and down by
    `0.25 × max(line height, box height)`; or
  - *i*'s box x is less than `last.x − 4 × max(last.height, box height)`. This is a jump
    back to the left, such as a new column.

  A line's box is the union of its characters' non-empty boxes.
- **R12.** A line made only of whitespace is dropped. The next kept line is marked as a
  paragraph start.
- **R13.** After that, paragraph starts on a page are marked by these tests. In them,
  `h = max(line height, 1)`; `margin` is the least x of the page's lines; the *usual gap*
  is the median of the gaps between consecutive lines, counting only gaps strictly between
  `−0.5h` and `2h`, or 0 when there are none; and a line counts as *below* the one before
  when its top ≤ the previous line's y + 0.5h.
  - The page's first line starts a paragraph when its x > `margin + 0.8 × its height`.
  - Any other line starts a paragraph when at least one of these holds:
    - It is below the one before, with a gap greater than `usual + 0.6h`.
    - Its height differs from the previous line's by more than 20% of the larger height.
    - It is below the one before, in the same column (left edges within `6h` of each
      other), and its x > the previous x + 0.8h, while the previous line starts within
      0.8h of `margin`.
    - It is below the one before, in the same column, and the previous line's right edge
      < this line's right edge − 4h, while the previous line's last non-blank character
      is one of `. : ! ? ) " ”`.
- **R14.** The document's first line is always a paragraph start. A page's unindented
  first line does not start a paragraph by itself, so it continues the previous page's
  last paragraph.
- **R15.** Words: a character is *blank* if it is whitespace. It is a *word* character if
  it is alphanumeric or `_`. Anything else is *punctuation*. With the big variants (`W`,
  `B`, `E`), every non-blank character counts as a word character. A line boundary always
  separates words.
- **R16.** When a `Viewport` arrives and there is no visual selection (R30), the cursor is
  kept in view:
  - If the cursor's line is above the first line in view, the cursor goes to the first
    non-blank character of that first line.
  - If it is below the last line in view, it goes to the first non-blank character of
    that last line.
  - The goal x is cleared and the buffer is marked to be shown.

  A line is *in view* when two things hold. First, it is on a page after the top page, or
  on the top page with its top ≤ `top_y + 1`. Second, it is on a page before the bottom
  page, or on the bottom page with its y ≥ `bottom_y − 1`.
- **R17.** A position always resolves to a character of a line (`cell_of`):
  - In an arrived page with lines, it resolves to the first line whose end is past the
    index (else the page's last line), with the index clamped into that line.
  - In a page with no lines, or one that has not arrived, it resolves to the start of the
    nearest earlier line (else the first line).
  - With no lines at all it resolves to nothing.
- **R18.** When all pages have arrived, the buffer's text is replaced (not as an undoable
  transaction). The new text is the pages in order, joined by `"\n\u{000C}\n"`. Each
  page's text is its lines' characters, joined by `"\n"`.
- **R19.** After a page arrives, the cursor is moved to the character that R17 resolves it
  to.

### The cursor

- **R20.** Every motion acts only when the cursor resolves to a character (R17).
  Otherwise it fails with `pdf-error`: "The PDF is not open yet" before `Opened`, and
  "This PDF has no text" after it. A motion that moves sets the reveal to `Cursor` and
  marks the buffer to be shown. Character motions stay within the line.
- **R21.** `j` and `k` move by `count` document lines, clamped to the first and last line.
  On the target line they go to the character whose box contains the goal x, or else the
  one whose box centre is nearest to it; empty boxes are skipped. The goal x is the
  previous goal x if one is set. Otherwise it is the centre x of the cursor's box, or the
  line's x for an empty box. Only `j`, `k` and scrolling (R26) keep the goal x; every other
  motion clears it.
- **R22.** Word motions follow Vim's `w`, `b` and `e`, using the character classes of R15.
  Each repeats `count` times and stops early when a step does not move.
- **R23.** The document start is the first non-blank character of document line 0. The
  start of page index *p* is the first non-blank character of the first line of the first
  arrived page at or after *p* that has lines, or else of the last line.
- **R24.** `}` moves to the first non-blank character of the next paragraph start, or to
  the last character of the document. `{` moves to this paragraph's first non-blank
  character if the cursor is after it; otherwise to the previous paragraph's (or to line
  0's start). In visual state, `}` moves to the last character of the paragraph's last
  line. If the cursor is already there, it moves to the end of the next paragraph instead.
  Each repeats `count` times.
- **R25.** `H` moves to the first non-blank character of line `first + count − 1`, capped
  at `last`. `M` moves to that of `first + (last − first) / 2` (integer division). `L`
  moves to that of `last − (count − 1)`, at least `first`. Here `first..last` are the
  lines in view (R16). Without a viewport, the cursor does not move.
- **R26.** A scroll of `s` screens (`±0.5` or `±1`, times count) does three things:
  - It queues `Scroll { screens: s }`.
  - It moves the cursor `round(n × s)` document lines, keeping the goal x. `n` is the
    number of lines in view, or 40 without a viewport. A result of 0 becomes `sign(s)`.
  - It sets the goal x.

  This happens in visual state too, where it grows or shrinks the selection.
- **R27.** `pdf-next-page` and `pdf-previous-page` take the page in view: the viewport's
  top page, or the cursor's page without a viewport.
- **R28.** `pdf_goto_page(n)` works as follows:
  - It fails with "The PDF is not open yet" when there are no pages.
  - Otherwise it clamps `n` to `1..=pages` and moves the cursor to that page's start
    (R23).
  - It clears the goal x and sets the reveal to `Page { page: n − 1, y: None }`.

  `pdf-goto-page` takes its argument in this order:
  - A string argument is parsed as an integer. A string that does not parse fails with
    `bad-input` "Not a page number: <text>".
  - Otherwise the prefix argument is the page number.
  - Otherwise it prompts "Go to page: ".
- **R29.** In a PDF buffer, the ex line is trimmed and then:
  - An integer goes to that page number (R28).
  - `$` goes to the last page.
  - `w`, `write`, `sav` and `saveas` save a copy as R60 says; a `!` after the name
    allows replacing a file (R71).
  - Anything else is handled by the ordinary ex commands.

### Visual selection and copying

- **R30.** A selection exists only while it lasts. With evil on, that means while the
  buffer's evil state is visual. With evil off, it lasts until it is ended or copied.
  - `pdf-visual`, `pdf-visual-line` and `pdf-visual-block` fail with "This PDF has no
    text to select" when there are no lines.
  - Run while a selection of the same kind exists, the command ends it (R31).
  - Run while a selection of another kind exists, it keeps the anchor and changes the
    kind.
  - Otherwise the anchor is the cursor.
  - With evil on and the buffer current, any pending operator or count is cancelled. The
    state becomes visual (charwise), visual linewise, or visual block, by kind.

  The ranges are found from the earlier end to the later end, one per document line in
  between:
  - **Char**: the first line runs from the earlier end's index, and the last line to the
    later end's index + 1. Lines in between are whole.
  - **Line**: every line is whole.
  - **Block**: on each line, the characters whose non-empty box has its centre x within
    `[min left, max right]` of the two ends' boxes. A line with none contributes no
    range. An end with an empty box spans just its line's x.
- **R31.** Ending a selection clears it and marks the buffer to be shown. If the buffer is
  current and in a visual state, evil goes to normal state.
- **R32.** `pdf-copy` works as follows:
  - With no selection it fails with `pdf-error` "Nothing is selected".
  - Otherwise the text is the ranges' characters, joined by `"\n"`, and the selection
    ends (R31).
  - Empty text leaves the kill ring alone and says "Nothing is selected".
  - Otherwise the text is pushed onto the kill ring, which reaches the clipboard as every
    kill does. The echo area says "Copied N character(s)", N counted in characters.
- **R33.** `pdf-visual-exchange` with a selection swaps the anchor and the cursor, clears
  the goal x and sets the reveal to `Cursor`. Without a selection it does nothing.
- **R34.** The reported selection text (`PdfInfo::selection`) is the same text as R32
  copies.

### Search

- **R35.** A search for pattern `P` treats the text as every document line's characters,
  with one space between consecutive lines. Case is folded (to the first character of the
  lowercase form) unless `P` has an uppercase character. Matches are exact and do not
  overlap: scanning goes on after a match's end. At most 2000 matches are found. An
  empty pattern finds nothing.
- **R36.** A search does the following, in order:
  1. It records `(P, direction)` as the last PDF search, which all PDF buffers share.
  2. It replaces the buffer's matches with the matches' ranges in Char form (R30) and
     marks the buffer to be shown.
  3. With no matches it fails with `pdf-error` "Not found: P".
  4. Otherwise, `count` times, it steps to the next match start strictly after the cursor
     (forward) or strictly before it (backward). Past the last (or first) match it wraps
     to the first (or last).
  5. The cursor goes to that start, the goal x is cleared and the reveal is `Cursor`.
  6. The echo area says "P: n of total", plus " (search wrapped)" if it wrapped.
- **R37.** `pdf-search` and `pdf-search-backward` behave by argument:
  - A non-empty string argument is searched for.
  - An empty string does nothing.
  - A non-string fails with `bad-input` "<command> takes a string, not <value>".
  - No argument prompts.
- **R38.** `n` repeats the last search in its own direction, and `N` in the other. Neither
  changes the recorded direction. With no search yet they fail with `pdf-error` "Nothing
  has been searched for in a PDF yet".
- **R39.** `pdf-search-clear` removes the matches. It marks the buffer to be shown only if
  there were matches.

### Mouse

- **R40.** A `Click { page, x, y }` puts the cursor on a character of that page's line
  nearest to y. That line is one containing y between its y and top, else the line whose
  centre y is nearest. On that line the character is chosen as R21 does for x. It clears
  the goal x. It also ends any selection; when the buffer is current and in a visual
  state, evil goes to normal state. A click on a page that has not arrived moves nothing,
  but still ends the selection.
- **R41.** `Selected { start, end }` makes a Char selection with its anchor at `start` and
  the cursor at `end`, and clears the goal x. If the buffer is current and evil is on, any
  pending operator is cancelled and the state becomes visual (charwise).

### Zoom, layout, colours

- **R42.** `pdf-zoom-in` and `pdf-zoom-out` work from the current percent: the set zoom,
  else the view's reported scale, else 100.
  - The steps are 25, 33, 50, 67, 80, 90, 100, 110, 125, 150, 175, 200, 300, 400.
  - Zooming in picks the first step greater than the current percent, or 400. Zooming
    out picks the last step less than it, or 25.
  - The zoom is set, the reveal is `Cursor`, `Zoom { percent: Some(step) }` is queued,
    and the echo area says "Zoom N%".
- **R43.** `pdf-fit-width` sets the zoom to `None`, sets the reveal to `Cursor`, and
  queues `Zoom { percent: None }`.
- **R44.** `pdf-toggle-continuous` flips the layout, sets the reveal to `Cursor`, and
  queues `Layout`. It says "Pages one after another" or "One page at a time".
- **R45.** Midnight is a single in-memory value, `Option<bool>`, for all PDF buffers. With
  `None`, it follows the theme (on when the theme is dark).
  - `pdf-view-midnight-mode` with a prefix argument sets it to `None` and says "PDFs
    follow the theme".
  - Without one, it sets it to the opposite of the current effective value, and says
    "Midnight mode on" or "Midnight mode off".
  - The change reaches the views through R6. It is not kept across runs.
- **R46.** The mode line shows the page and the zoom:
  - **Position**: `opening` before `Opened`, `unreadable` after `Failed`, and otherwise
    `"<top page + 1>/<pages>"`, where the top page is as in R27.
  - **Zoom segment**: `"<zoom>%"` when a zoom is set. With fit-to-width it shows
    `"fit <scale>%"` once the view has reported a scale, and `"fit"` before that.

### Links and the outline

- **R47.** `pdf-follow-link` looks for a link on the cursor's page whose rectangle
  contains the centre of the cursor's (non-empty) box. If there is no box or no such
  link, it fails with `pdf-error` "No link here". The link's text is every character of
  the page whose non-empty box centre is inside the link's rectangle, in page order.
  - A `Page` target works as R51's "go to a place" does.
  - A `Url` target is followed as R48–R50 say.
- **R48.** A link URL that does not parse fails with "Not an address: <url>". A scheme
  other than `http`, `https` and `file` fails with "Not following a <scheme>: link of a
  PDF: <url>".
- **R49.** A `file:` URL that converts to a path asks "The PDF's link opens the file
  <path> on this machine. Open it?". Yes opens it as `find-file` does. A `file:` URL with
  no path fails with "Not a file: <url>".
- **R50.** An `http(s)` URL is passed to the link check (`link_check::doubt`) with the
  link's text, from `Terminal`.
  - If the check doubts it, the user is asked "Follow <url>? (<why>)".
  - Otherwise, or on yes, the URL opens in a new page buffer, which becomes current. The
    echo area says "Opened <url>". The PDF buffer stays.
  - The profile is the source's `profile` for a `Download`, and `default` for a `File`.
- **R51.** `imenu` in a PDF buffer works as follows:
  - An empty outline says "This PDF has no outline".
  - Otherwise it prompts "Go to heading: " with one candidate per outline entry, in
    order, labelled by its trimmed title nested under its parents. Each is annotated
    `p. <page number>`, a match is required, and the order is kept.
  - Choosing one *goes to a place* `(page, y)`: the cursor goes to the first non-blank
    character of the page's first line whose y ≤ `y + 1` (else the last line, or line 0
    without `y`), and the reveal is `Page { page, y }`.

### PDFs from the web

- **R52.** `pdf_arrived(page, url, path)` is the host's report that the PDF page buffer
  `page` shows, which the owner asked edom's view to open (`web-pdf-open`, R68), was
  downloaded into `path`. It works as follows:
  1. If an `on_next_pdf` hook waits for `page`, the hook is removed and called with
     `PdfArrival { page, url, path, profile }`. If it answers `Taken`, the editor queues
     `Close { buffer: 0, delete: Some(path) }` and returns `None`.
  2. Otherwise a PDF buffer is made in the page's workspace, with source
     `Download { url, path, page, profile }`.
     - Its name is the URL's last non-empty path segment, percent-decoded with `/` and
       NUL replaced by `_` and then cleaned (R70), or `document.pdf` when that leaves
       nothing. The name is made unique.
     - `page` is recorded only when the page had a navigation history.
  3. Every window that showed the page now shows the PDF buffer.
  4. If the page had no history and no window shows it any more, the page buffer is
     killed.
  5. It returns the PDF buffer.

  If making the buffer fails, the error is put in the echo area, `Close { buffer: 0,
  delete }` is queued, and it returns `None`.
- **R70.** A buffer name taken from a URL (R52) is cleaned as a page's title is (R6 of
  `spec/web/browser.md`, SEC-0101): `unicode::shown_name(name, 200)` removes the format
  characters that hide text (U+202E and the like), turns control characters into spaces,
  keeps at most 200 characters and trims. So `.../report%E2%80%AEfdp.exe.pdf` names the
  buffer `reportfdp.exe.pdf`.
- **R53.** `on_next_pdf(page, hook)` replaces any hook already waiting for `page`. A hook
  runs at most once. `pdf_hook_waiting(page)` says whether one waits.
- **R54.** The downloaded file of a `Download` source is removed when its buffer is killed
  (R4). This happens for every profile.
- **R55.** `pdf-back` works as follows:
  - For a `Download` source whose `page` is recorded and still exists, every window
    showing the PDF buffer now shows the page, and the PDF buffer is killed.
  - Any other PDF source fails with `pdf-error` "No earlier page in this buffer".

### The macOS view (host)

- **R56.** The host makes, places and destroys PDF views as follows:
  - On `Open`, it makes one hidden `PDFView` for the buffer in a clipping container. The
    view is in continuous mode and auto-scales (fit-to-width). Its identifier is
    `edom-pdf-<buffer>`.
  - If PDFKit is missing, it reports `Failed` "PDFKit is not there". If the file cannot be
    read as a PDF, it reports `Failed` "the file is not a PDF PDFKit can read". If the
    document is locked, it reports `Failed` "the PDF is locked with a password".
  - Otherwise it reports `Opened` with the page count, the outline and the document
    attribute `Title` when that is a string. The outline is depth-first, capped at 5000
    entries.
  - A second `Open` for a view that exists is ignored.
  - The engine lists PDF buffers among the web surfaces with `pdf: true`, and the host
    places the view in one window's box, as for web views (WIN-0017).
  - On `Close`, or when the buffer is no longer listed, the view is destroyed.
- **R57.** The host reads text within a budget each time it takes events:
  - Pages are read in index order.
  - All PDF views together spend at most 12 ms (`PDF_TEXT_BUDGET`), checked between
    pages, and within a page after every 32 characters.
  - A page left unfinished is resumed at the next call, and the host wakes itself to get
    one.
  - Each page is read inside its own autorelease pool.
  - A page's text is cut at 2^20 characters.
  - Each character's box comes from `selectionForRange:` of that character's UTF-16 range
    (a range of one scalar value), then `boundsForPage:`.
  - A page PDFKit does not return is reported as empty text with size 0×0.
  - The line breaks of R10 get a zero box (R73).
  - `Page` reports carry character indices, not UTF-16 units. The host keeps each page's
    UTF-16 offsets to map them back.
- **R73.** The host and the core agree on what breaks a line: U+000A, U+000D, U+2028,
  U+2029 and U+000C (`edom_webview::pdf::is_line_break`, the same list as R10). The host
  asks PDFKit for no box for these characters and reports a zero box.
- **R58.** On `Show`, the view's highlighted selections become, in this order:
  - the matches, in `matched` at alpha 0.55;
  - the selection, in `selection` at alpha 0.55;
  - the cursor's character, in `cursor` at alpha 0.75.

  The view's own selection is not used. Before any `Style`, the colours default to cursor
  `0xFF9500`, selection `0x7FB2FF`, match `0xFFE066` and background `0x808080`. Then the
  reveal is applied:
  - `Cursor` scrolls only when the cursor's highlight is not inside the view's bounds,
    with one highlight-height of margin above and below. It then goes to a rectangle
    3 highlight-heights taller than the highlight on each side.
  - `Page { page, y }` puts that y of the page (its media box top without `y`) at the top
    of the view.

  After a `Show`, `Scroll`, `Zoom` or `Layout`, and whenever the view scrolls, zooms or
  changes page, the host reports `Viewport`. The viewport is taken at the view's
  horizontal centre, 1 point inside its top and bottom edges. It is reported only when
  it changed, but always after `Zoom` and `Layout`. The host also reports `Scale`, which
  is the scale factor × 100, rounded.
- **R59.** `Style` sets the container's background to `background`. In midnight mode the
  background is set to `0xFFFFFF − background` instead, and the content filters
  `CIColorInvert` and `CIHueAdjust` (angle π) are applied, so that the result shows the
  theme's background with hues kept.

### Saving a copy

- **R60.** `:w FILE` (R29) expands FILE against the buffer's default directory and calls
  `pdf_save_as`, replacing a file only for `:w! FILE` (R71). A bare `:w` fails with
  `pdf-error` "A PDF is not written to its own file; :w FILE writes a copy".
- **R61.** `pdf_save_as(b, path, replace)` works as follows:
  1. It makes `path` absolute.
  2. If `path` is a directory, the target is that directory joined with the buffer's name
     cleaned as a download's name (`web::clean_download_name`). If that target exists, it
     fails with "<target> exists; give the file's whole name to replace it".
  3. A target equal to the source's path fails with "That is the PDF's own file".
  4. Otherwise it writes the target as R71 says and says "Wrote <target>". A copy or
     write error is reported as `pdf-error` with the broker's message.
- **R71.** When the target of R61 does not exist, the source is copied to it through the
  file broker (`copy_tree`). When it exists:
  - if it is not a regular file, the save fails with `pdf-error` "<target> is not a
    regular file";
  - without `replace`, it fails with `pdf-error` "File exists (add ! to override)", as
    Vim's `:w FILE` does (E13);
  - with `replace`, the source is copied through the broker over the target as
    `write_atomic` writes one (`FileAccess::replace_with_copy`, third round 2026-11-22): a
    copy under a fresh name beside the target, with the target's permission bits, flushed,
    renamed over the file a link at the target names (the link stays), the directory
    flushed; so the target holds the old content or the whole copy, keeps its permission
    bits, and the copy keeps the source's quarantine (R100).

  `replace` is true for `:w! FILE` (and the other names of R29 with `!`) and after a yes
  to `pdf-save-as`'s question (R62); false otherwise. A directory's target (R61 step 2)
  and the source's own file (step 3) are refused whatever `replace` is.
- **R62.** `pdf-save-as` behaves by argument:
  - A non-blank string argument is expanded against the default directory. When that
    names an existing regular file, the user is asked "File <path> exists; overwrite?",
    and on yes R61 runs with `replace`. Otherwise R61 runs without it.
  - Without an argument it prompts "Save PDF as: " with file-name completion, starting
    from the default directory followed by `/`.

### Other

- **R63.** The engine gives PDF buffers the icon `file` tinted `prose`.
- **R64.** A click on the mode line's position runs `pdf-goto-page` in a PDF buffer, and
  `goto-line` elsewhere.
- **R72.** The mode line's `zoom` segment (R46) in a PDF buffer runs `pdf-fit-width` when
  clicked (`mode_line_segment_command`). A web page's zoom runs `web-zoom-reset`.
- **R74.** `pdf-back` is `local`, as `kill-buffer` is: the file it removes with the buffer
  is the host's own temporary download (R54, R68), never one of the owner's files.
- **R65.** Without a host, PDF buffers still work in full on the core side: commands are
  queued and nobody takes them. The buffer's text (R18) is what a window that draws the
  buffer itself shows.
- **R66.** A PDF view never takes keyboard focus for the editor's keys. When a key's
  target is the editor and any other view is first responder (a `PDFView` after a click,
  for example), the key monitor makes the window's own view first responder first
  (WV-0063). A left click on a PDF view selects the window it was placed in (WV-0061).

### Responses that are PDFs (host)

- **R67.** `is_pdf_response(mime, url)` holds in two cases:
  - The MIME type, before any `;`, trimmed and lowercased, is `application/pdf` or
    `application/x-pdf`.
  - The URL's path (before `?` or `#`), lowercased, ends in `.pdf`, and the type is
    empty, `application/octet-stream`, `binary/octet-stream` or `application/download`.
- **R68.** A main-frame response that is a PDF is shown by WebKit's own viewer in the
  page's view, in WebKit's sandboxed processes, whoever started the navigation
  (`spec/web/browser-security#R22`, owner's decision 2026-11-22, WV-0067). `web-pdf-open`
  (`g P` in `web/normal`, `C-c C-d` in `web/emacs`) sends `WebCommand::OpenPdf { buffer,
  url }` for the page's URL; while the host has a PDF directory it fetches that URL as a
  download through the view's own data store (`startDownloadUsingRequest`), so it carries
  the page's cookies, and the view stays on its page. A response that is not a PDF (R67)
  is cancelled before it is written and the echo area says "The PDF <url> could not be
  downloaded: it is not a PDF". A PDF file on disk opens in edom's view as before
  (R1). The directory is
  `$TMPDIR/edom-pdf-<pid>/`. It is made (after removing any old one) with mode 0700 when
  the host starts, and removed with its contents when the host goes.
  - The file is `<n>-<download_name(suggested)>`, where `n` counts from 0 per process.
    Any file already at that path is removed first.
  - On success the file is set to mode 0600 and quarantined, and the host reports it
    (`pdf_arrived`). If no buffer is made, the host removes the file.
  - On failure the partial file is removed and the echo area says "The PDF <url> could
    not be downloaded: <message>".
  - The host removes a `Close` command's `delete` file only when it lies directly in its
    PDF directory.
- **R69.** `download_name(s)` takes the last `/`- or `\`-separated part of `s`. From it, it
  drops control characters, `:`, and the format characters of `hides_text`. It keeps at
  most 100 characters. It then strips leading `.` and white space and trims the result. An empty result
  becomes `document`. `.pdf` is appended unless the name already ends in `.pdf`
  (ASCII-case-insensitive).

### Bounds on a document

Every limit below is a constant of the code it names; "proposed" marks a limit this
specification sets that the code does not have yet (§10).

- **R76.** The host reads text for page indices `0..min(pages, 100_000)` only
  (`PDF_PAGES_MAX`, proposed). `Opened` still carries PDFKit's true page count, and each
  page at index ≥ 100,000 is reported as `Page` with empty text, no links and size 0×0, so
  R18 still happens and the mode line's count (R46) is the true one. R106 bounds how
  many such reports there are.
- **R77.** The core ignores a `Page` event that arrives before `Opened`, and one whose
  index is ≥ the page count `Opened` gave. The document never grows after `Opened`. Its
  page count, the length of every per-page table, and `PdfInfo::pages` are those of
  `Opened` until the buffer is killed.
- **R78.** The host stops reading characters once the pages it has read for one document
  total 2^26 characters (`PDF_DOC_CHARS_MAX`, proposed). Every later page is reported as
  in R76 (empty text, no links), but with its real size. With R57's per-page cut, the
  core's text model and the buffer text of R18 hold at most 2^26 + 3 × pages characters.
- **R79.** A page reports at most 10,000 links (`PDF_LINKS_MAX`, proposed), the first
  in PDFKit's annotation order; a link whose URL is longer than 8,192 bytes of UTF-8 is
  left out. The host stops looking at a page's annotations after 100,000 of them.
- **R80.** An outline entry's title and the document's title are cleaned with
  `unicode::shown_name(title, 200)` (format characters of `hides_text` removed, control
  characters made spaces, at most 200 characters and an ellipsis) before the core keeps
  them. So `imenu`'s candidates (R51) never carry U+202E or a newline. The outline is at
  most 5000 entries (R56) and at most 64 levels deep (R115).
- **R81.** A link or outline destination whose page index is not < the document's page
  count (PDFKit's `indexForPage:` answers `NSNotFound` for a page of no document) is
  dropped by the host: no `PdfLinkInfo` and no outline entry carries it. A `y` that is not
  finite or whose magnitude is ≥ 1e30 is `None` (already so, `pdf_destination`).
- **R82.** A box is *unusable* when any of its four numbers is not finite (NaN or ±∞,
  for example from an `f64` beyond `f32`'s range). The host reports an unusable box as a
  zero box, and the core treats an unusable box as an empty box (R9, R11, R21, R30, R40,
  R47). `Click` and `Viewport` coordinates that are not finite move nothing.
- **R83.** A PDF search pattern is at most 1,000 characters. A longer one fails with
  `pdf-error` "A PDF search is at most 1000 characters" and records nothing.
  `find_all` is O(document characters × pattern length) in the worst case, so this bounds
  one search to about 2^36 comparisons.
- **R84.** A `Show` carries at most 10,000 selection ranges and at most 10,000 match
  ranges (proposed): the ones whose lines are nearest the cursor's line. `pdf-copy` (R32)
  and `PdfInfo::selection` (R34) still use every range. The host makes one `PDFSelection`
  per range, on the main thread, for every `Show`.
- **R105.** `Open` of a file larger than 1 GiB fails with `Failed` "the PDF is larger
  than 1 GiB" before PDFKit sees it (proposed). PDFKit's `initWithURL:` parses on the main
  thread and is not budgeted (R94).
- **R106.** A document whose `pageCount` is above 1,000,000 (`PDF_PAGE_COUNT_MAX`,
  proposed) is *unreadable*: the host reports `Failed` "the PDF has more than 1000000
  pages" and reads no page. So the core's per-page tables (R77) and R76's empty reports
  number at most 1,000,000. A page tree whose `/Kids` name one page object again and
  again makes a file of a few kilobytes claim millions of pages.
- **R110.** A search (R35) and each repeat of it (R38) use, beyond the text model itself,
  memory O(pattern length + matches): they do not copy the document's text. With R78 a
  search then never allocates in proportion to the document.
- **R111.** A PDF downloaded for a PDF buffer (R68) is cancelled once it has written more
  than 1 GiB (R105's bound), its partial file is removed, and the echo area says "The PDF
  <url> could not be downloaded: it is larger than 1 GiB" (proposed). An endless
  `application/pdf` response the owner asked edom's view to open then cannot fill
  `$TMPDIR`.
- **R112.** At most 8 PDF buffers made from one page's PDFs (R52) are alive at once
  (proposed). A later arrival for that page is refused as R90 refuses one (its file
  removed, no buffer, the hook not run), and the echo area says "Too many PDFs from
  <page buffer name>". A page that no window shows still runs its scripts, and without
  this it can send its main frame to PDF after PDF, each a buffer, a file and a PDFKit
  parse on the main thread (R94).
- **R115.** The host visits at most 5000 outline nodes (`PDF_OUTLINE_MAX`), whether it
  keeps them or not, and none deeper than 64 levels (proposed). A node without a title or a
  destination still counts. So reading an outline is bounded whatever its shape, and
  R80's depth bound holds.
- **R117.** After a drag over a PDF view, the host reads the view's selection by its first
  and last text ranges only (R41) and never asks for the selection's whole text
  (`string`) (proposed). A drag over a whole long document then costs two ranges on the
  main thread, not the document's text.

### Lifecycle and errors

- **R85.** A PDF buffer's document is in one of three states:
  - **opening**: from R3 until `Opened` or `Failed`;
  - **open**: after `Opened`;
  - **unreadable**: after `Failed` while opening.

  Only the host's first answer to an `Open` counts: `Opened` or `Failed` in another state
  is ignored. In *unreadable*, the mode line shows `unreadable` (R46), every motion and
  `pdf-goto-page` fail with `pdf-error` "This PDF has no text" (as §5 says; not R20's
  "The PDF is not open yet", which is for *opening*), the visual commands fail as R30
  says, and the buffer stays until it is killed. Nothing reopens it; visiting the
  same path again finds the same buffer (R2).
- **R86.** When a PDFKit call answers nil or nothing, the host goes on as follows and
  never panics:
  - `pageAtIndex:` nil: the page is reported empty with size 0×0 (R57).
  - A page's `string` nil: empty text, with the page's size and links.
  - `selectionForRange:` nil: a zero box for that character.
  - `documentAttributes` nil, or a `Title` that is not a string: no title.
  - `outlineRoot` nil: an empty outline. A child that is nil is skipped.
  - `pageForPoint:nearest:` nil: no `Click` and no `Viewport` is reported.
  - `NSColor`, `CIFilter` or `PDFDestination` missing: that colour, filter or reveal is
    left out; the rest of the command is obeyed.
- **R87.** When the host cannot make its PDF directory (R68: removing an old one or
  `mkdir` with mode 0700 fails, for example because something else made it first), it has
  no PDF directory: pages' PDFs are shown by WebKit's own viewer (WV-0044) and nothing is
  downloaded for PDF buffers. A directory that exists is never used as it is.
- **R88.** At start the host removes every `$TMPDIR/edom-pdf-<n>/` whose `<n>` is not the
  pid of a running process, with its contents (proposed). A crash (or a kill) skips the
  host's `Drop`, so without this a private profile's PDF outlives its buffer and the run.
- **R89.** When a page's web view is destroyed while a PDF download of its own (R68) is
  running, the host cancels the download, removes its partial file and reports neither
  `PdfDownloaded` nor `PdfDownloadFailed` (as SEC-0101 says of downloads).
- **R90.** `pdf_arrived(page, ...)` for a `page` that is no longer a page buffer makes no
  buffer: it drops any hook still registered for `page`, queues `Close { buffer: 0,
  delete: Some(path) }` and returns `None`. The profile of a `Download` source is always
  the profile of a page buffer that existed when the PDF arrived, never `default` by
  fallback for a page that is gone.

### Order and concurrency

- **R91.** Buffer ids are never reused (`spec/core/tree.md`), so a host event that comes
  after its buffer was killed reaches no buffer (R7 ignores it), even when a new PDF
  buffer was made since.
- **R92.** The host obeys the commands of one `take_pdf_commands` in their order. A
  command for a view that does not exist (never opened, failed, or closed earlier in the
  same take) does nothing, except a `Close`'s `delete`, which R68's directory check still
  governs. `Style` for a buffer comes before its `Show` in a take (R6), so a `Show` right
  after `Open` is drawn in the theme's colours.
- **R93.** The PDF views' callbacks (the view's delegate, its notifications, the click
  monitor, the download delegate) only record events in the host's queues, set file modes
  and the quarantine, and wake the host. They never call into the core, never message the
  view that called them back, and never run while the core handles a `PdfEvent`. So an
  event is handled at the next `take_events`, after every command taken before it.
- **R94.** The host's work per `take_events` on the main thread is the R57 budget plus
  these calls, which are not split: `initWithURL:`, `pageCount` and the outline (≤ 5000
  entries) once per `Open`; per page, `string` and the annotations (≤ R79). No other
  PDFKit call reads a whole document.
- **R95.** The core's work for one `Page` event is O(that page's characters + the
  document's lines), and filling the buffer text (R18) is O(the document's characters).
  Neither is quadratic in the page count.
- **R102.** No `PdfEvent`, whatever its numbers (any page index, any character index,
  NaN or infinite coordinates, `start` after `end`, a `Selected` on pages that have not
  arrived), makes the core panic. Indices are resolved as R17 says; what resolves to
  nothing moves nothing.
- **R108.** Going to a place (R51's outline entries, a `Page` link of R47) whose page index
  is not < the page count fails with `pdf-error` "That place is not in the PDF": the
  cursor does not move and no `Page` reveal is queued. With R81 on the host's side, this
  is the core's own check, so no reveal ever names a page that is not there.
- **R109.** The host never sends PDFKit's `pageAtIndex:` an index that is not < the
  document's `pageCount`. A `Show` whose cursor or reveal names such a page draws the
  highlights it can and scrolls nowhere. (Whether PDFKit raises for such an index is
  unverified; an Objective-C exception that unwinds into Rust aborts the process.)
- **R116.** When an `on_next_pdf` hook answers `Taken` (R52), the downloaded file is
  removed at the host's next take of commands (the `Close { buffer: 0, delete }` it was
  given). A hook that keeps the PDF copies or moves it before it returns; the path it
  was given is never valid after that.

### A document from someone else

- **R96.** edom never writes a PDF document through PDFKit: no `writeToURL:`,
  `writeToFile:` or `dataRepresentation` is sent. A copy (R61, R71) is the file's bytes on
  disk. Form fields and annotations cannot be edited in the view, since no key reaches it
  (R66, R98).
- **R97.** The view follows only links within the document. Every action other than a
  go-to within the document is either reported as `Link` (a URL action) or not run:
  remote go-to (another file), launch, named actions (print, for example), form submit
  and reset, and JavaScript. The delegate answers `PDFViewOpenPDF:forRemoteGoToAction:`
  and `PDFViewPerformPrint:` by doing nothing.
- **R98.** No key event is ever delivered to a `PDFView`. Every key in a PDF buffer
  resolves through the editor's keymaps (R66, WV-0063), including keys typed while
  PDFKit is first responder after a click or a drag.
- **R99.** Text a PDF chooses that the editor shows in the echo area or a question (a
  link's URL in R48 and R50, a `file:` link's path in R49, a host's `Failed` message) is
  cleaned with `unicode::shown_name(text, 2000)` first. A question names the URL as it
  will be opened.
- **R100.** A copy of a `Download` source (R61, R71) carries the quarantine attribute,
  whether it is made by `copy_tree` or written by `write_atomic` over a file.
- **R101.** Writing a copy (R61, R71) runs off the editor's thread, as saves do
  (FILES-0020): the echo area says "Writing <target>..." and then "Wrote <target>" or
  the error. A new target is created exclusively (`O_EXCL`), so a file made there between
  the check and the copy is never replaced, and a copy that fails leaves no partial
  target (proposed).
- **R113.** A PDF view shows no menu of PDFKit's own: a secondary click or a control-click
  on it opens nothing (proposed). Its display mode, zoom, copying (to the system
  pasteboard, past the kill ring) and "Look Up" or "Search With" (the system's browser,
  past R48–R50) are reached only through §3's commands.
- **R114.** A `Link` event (a click on a link in the view, R7) is checked as `RET` on the
  link is (R47, R50): its text is the text under the first link, in page order from the
  viewport's top page over the pages that have arrived, whose target is `Url` of that URL.
  When no arrived page has such a link, the user is asked "Follow <url>? (the link's text
  is not known)". So a click never opens a link that `RET` on it would have asked about.

### Persistence and privacy

- **R107.** A PDF buffer is never written to the session file as text
  (`spec/core/session.md`). A `File` source is kept as its path and comes back by
  visiting it (R1), as a PDF buffer. A `Download` source is not kept at all, in any
  profile: not its name, its URL or its text, since its file goes with the run (R68).
- **R118.** With `savehist-mode` on, a search answered in a PDF buffer whose source is a
  `Download` of the `private` profile is not added to the `pdf-search` history, so it
  never reaches the histories file (P-10, `spec/input/minibuffer.md`) (proposed).

### Hardening, third pass (2026-11-22)

- **R119.** *A downloaded PDF outlives the system's cleaning of temporary files.* macOS
  removes files in the per-user temporary directory (`$TMPDIR`, under `/var/folders`) that
  have not been used for some days, and at a restart. A PDF buffer may stay open for longer than
  that, and `pdf-save-as` (R61, R71) copies from
  its file. The host MUST keep each downloaded PDF it has made a buffer for either open
  (a file descriptor held for as long as the buffer is, and copied from by it) or in a
  directory the system does not clean (under `~/Library/Caches/edom/`, 0700, with R68's
  and R88's removal); and `pdf-save-as` of a buffer whose file is gone MUST fail with
  `The PDF's downloaded file is gone; reload the page to download it again`, never copy
  a file that another later took the name of (Divergences, R119).

### Hardening, fourth pass (2026-11-22)

- **R120.** *A page's PDF is read as its page.* A PDF buffer whose source is a `Download`
  (R52, R68) holds what a web page served: for `spec/web/browser-security#R29` and `#R44`
  it is read as a page of its URL's host in its profile. A principal other than the owner
  reads its text, characters and selection (every query R29 counts as reading) only with a
  `page` grant for that host, and never when the profile is `private`; the refusals are
  R29's. `pdf-save-as` and the copy commands run by such a principal are refused the same
  way. A `File` source is a file of the owner's, under the file grants as any file is.

### Following the file (2026-11-25)

- **R121.** A PDF buffer *follows its file* when its source is `File(path)` and
  `global-auto-revert-mode` is on or the buffer's own `auto-revert-mode` is. The core
  MUST then look at the file at most every 250 ms (`PDF_RELOAD_INTERVAL`), off the
  editor's thread, with one `stat`, and take a change only once the file has *settled*:
  - its size and modification time differ from those the buffer shows (what the view
    read when it opened or last reloaded it);
  - they were the same on two looks at least 250 ms apart (`PDF_RELOAD_QUIET_NS`) by the
    file system's clock, and the modification time is at least that old;
  - the file is *whole*: it starts with `%PDF-` and its last 2048 bytes hold `%%EOF`. A
    file over 256 MiB (`PDF_RELOAD_READ_MAX`) is not read for this; it is taken once its
    modification time is a second old (`PDF_RELOAD_SETTLE_NS`).

  A file missing or not a regular file on a look (between a write and a rename) is no
  change: the look forgets what was pending, and the buffer shows what it showed. A PDF
  rewritten in place (pdfTeX), or written beside and renamed over (typst, tectonic), is
  each taken once, when it has settled. The watcher MUST start when a followed PDF buffer
  is made, not at the host's next poll: a host polls only when something wakes it (found by
  the windowed test, 2026-11-25). A change seen while the view is still opening the
  file is taken once the view has answered `Opened`. edom never changes a PDF document
  (R96): a PDF buffer has no unsaved changes or annotations of its own for a reload to
  lose.
- **R122.** A settled change, or `revert-buffer` of the buffer (at once, whatever has
  settled), queues `Reload { buffer, path }` and counts it unanswered. The host MUST read
  the new file; when it cannot (not a PDF, locked), it MUST keep showing the old document
  and answer `Failed`, which the core takes as the reload's answer: the echo area says
  "Cannot reload the PDF: <message>" (if the buffer is current) and nothing else changes.
  Otherwise the host MUST put the new document in the view in place of the old within one
  turn of the run loop, keeping the display mode, the zoom (fit-to-width or the scale) and
  the scroll position (the clip view's origin, clamped to the new document), with no
  frame drawn between, and answer `Opened` and then each page's text, as for an open. The
  core takes that `Opened` as the reload's answer: the document becomes the new one; the
  selection (ending visual state if the buffer is current) and the matches go; the cursor
  stays where it was and is put back on a character (R17) once its page of the new
  document has arrived (or all have); no reveal is queued, so the view stays where it
  was. While a reload is unanswered, `Page` events are the old document's and are not
  taken; the mode line keeps showing the old document's page and count. Of several
  reloads unanswered, only the last one's answer changes anything. `revert-buffer` of a
  `Download` source fails with `pdf-error` "A PDF from a web page is not read again;
  reload the page for a new one".
- **R123.** A PDF buffer whose document is *unreadable* (R85) and whose file then changes
  and settles (R121) is opened again: `Open { buffer, path }` is queued, and the first
  answer counts as for a new buffer. So a build that left a broken PDF and a later one that
  fixed it end with the PDF shown.

### SyncTeX (2026-11-25)

- **R124.** A PDF buffer's *SyncTeX file* is `NAME.synctex.gz`, else `NAME.synctex`, beside
  `NAME.pdf` (a `File` source), when it is a regular file. A gzip file (`1f 8b`) is
  inflated as it is read; anything else is read as text. It is read by edom, never by a
  program, on a thread of its own, at each search (so it is never out of date with the
  PDF). Without one, a search fails with `pdf-error` "No SyncTeX file beside NAME.pdf:
  compile it with -synctex=1"; a `Download` source fails with "A PDF from a web page has
  no SyncTeX file".
- **R125.** *Backward search* (pdf-tools' `pdf-sync-backward-search`): `g d` (normal
  state) and `C-c C-g` (every state) search at the centre of the cursor's character box,
  and a Command-click on the view (`SyncClick`) puts the cursor there as a click does
  (R40) and then runs `pdf-sync-backward-search-mouse` at that point. The point is taken
  to SyncTeX's coordinates (big points from the page's top-left corner,
  `y = page height − y`), and the source line is the one of the record nearest it: in the
  smallest line box (`(` or `h`) that holds the point, the record of that box just left of
  the point (else nearest across), else the box's own line or its nearest enclosing
  box's; in no line box, the nearest record that is not a page's vbox (vertical distance
  counting four times the horizontal), else the nearest vbox. Records with line 0 or an
  input never named are skipped. The source file is then visited in the window of the
  current workspace that shows it, else in another window (`other-window-for-display`),
  that window is selected, and point goes to the start of the line (and to the column when
  the record has one, clamped to the line). The echo area says
  "SyncTeX: <file>:<line>". With no line found it says "SyncTeX: no line of the source is
  here". A search on a page that has not arrived fails with "That page of the PDF has not
  been read yet". `pdf-sync-backward-search-mouse` with no Command-click yet fails with "No
  PDF has been Command-clicked".
- **R126.** *Forward search* (`pdf_sync_forward(b, file, line)`, pdf-tools'
  `pdf-sync-forward-search`, run by the latex package): the inputs the SyncTeX file names
  that are `file` (the same path once relative names are taken from the SyncTeX file's
  directory and `.` and `..` removed, or the same file once both are canonical) are
  searched for the first record of line `line`, else of the nearest line after it, else of
  the nearest line before it (a page's vbox not counting). Its place is the record's `h`,
  and the baseline, height and depth of the line box it is in. The PDF's cursor then goes
  to the character at that `h` (plus 1 point) on the line of text nearest the middle of
  that box, the goal x is cleared, the selection ends, and the reveal is `Cursor`, so the
  view scrolls to the line and the cursor's highlight marks it (pdf-tools draws an arrow
  instead). The place waits, and is shown when it can be, while its page has not arrived
  or a reload is unanswered (`PdfInfo::sync_pending`). A file not among the inputs, or
  with no record, says "SyncTeX: <file name>:<line> is not in <PDF buffer name>". A search
  started after another, or before a reload, makes the earlier one's answer go unheeded.
- **R127.** *A SyncTeX file is the project's, so it is bounded*: at most 64 MiB on disk
  (`SYNCTEX_FILE_MAX`), at most 512 MiB unpacked (`SYNCTEX_TEXT_MAX`, a gzip bomb stops
  there), lines at most 64 KiB (`SYNCTEX_LINE_MAX`), at most 65,536 inputs, 2^20 records
  of one page and boxes 4096 deep, input names at most 4096 bytes. Past a bound the search
  fails with a message saying which, in the echo area after "SyncTeX: ". A file whose
  first line is not `SyncTeX Version:` fails with "This is not a SyncTeX file". A record
  whose fields do not parse as 32-bit integers is skipped (a box that does not parse still
  opens one, so its end closes the right box). No input makes the parser panic.
- **R128.** A backward search opens only what is a regular file on this machine: the name a
  SyncTeX file gives is local (never a host's), and one that is not there fails with
  "SyncTeX: <name> is not there", the name cleaned as R99 cleans text (at most 2000
  characters, no characters that hide or reorder text). Opening it is visiting a file, as
  `find-file` does: no code runs.

### Images

- **R129.** Visiting an existing path with an image's extension (ASCII case-insensitive:
  `png`, `apng`, `jpg`, `jpeg`, `jpe`, `jfif`, `gif`, `webp`, `heic`, `heif`, `avif`, `tif`,
  `tiff`, `bmp`, `ico`, `icns`, `jp2`, `j2k`, `jxl`, `tga`, `psd`) makes or finds a PDF
  buffer as R1 to R3 say, with the major mode `image-mode` ("Image"). `svg` is text and
  opens as text. The image is a document of one page without text; of an animation or a
  file of several images, one image is shown. It differs from a PDF so:
  - midnight mode (R45) MUST NOT reach it: its `Style` has `midnight` false;
  - `pdf-next-line` and `pdf-previous-line` scroll it by a tenth of the view's height,
    times the count, where R20 would fail;
  - it is as wide as the view only when that makes it smaller: when the view reports a scale
    above 100% that the owner did not ask for, the zoom becomes 100%. `pdf-fit-width` (`=`)
    enlarges it to the width;
  - a change of its file is taken once it has settled; R121's *whole* is not asked;
  - it is shared under its own name, with no `.pdf` added;
  - a file macOS cannot decode is *unreadable*: "Cannot show the image: the file is not an
    image macOS can read".
- **R130.** The host MUST decode a file as an image only when its name does not end in
  `.pdf`. Every download's does (R69), so bytes from a web page never reach the image
  decoders in edom's process.

### Regressions

- **R103.** No `pdf*` layer binds the leader key (`SPC` in evil's normal and visual
  states, by default) or the localleader. In a PDF buffer they resolve as in any buffer
  (25e0a7dc, WV-0063: `SPC` paged the PDF down instead of opening the leader).
- **R104.** When the view changes its own scale (a pinch, PDFKit's context menu) the core
  follows: a `Scale` that differs from a set zoom by more than 1 percent clears the zoom to
  the reported scale (`zoom = Some(scale)`), so `pdf-zoom-in` steps from what is shown and
  the mode line (R46) shows it. A change of display mode the view makes itself is reported
  as `Layout` would be and sets `continuous` (proposed).

## 5. State and persistence

In memory, the core keeps one document per PDF buffer:

- the source;
- the text model;
- whether it is open, and any failure;
- the title and the outline;
- the cursor and the goal x;
- the selection;
- the matches;
- the viewport, the zoom, the scale and the layout;
- the pending reveal;
- the last style sent.

Shared by all PDF buffers: the command queue, the set of buffers to show again, the
`on_next_pdf` hooks, the last search, and the midnight override.

None of this is written to disk; the session file keeps at most a `File` source's path
(R107). Reopening a PDF starts again from R3.

The only crash points are a copy's (R71, R101): a copy to a new target that is cut short
leaves no target (proposed; today a partial one), and a replacing copy leaves the target
whole, old or new, with at most its temporary `<target>.edom-copy-<pid>` beside it.

The host keeps, per view:

- the PDFKit view and document;
- the per-page UTF-16 offsets;
- the last viewport;
- a partly read page.

On disk, the only files are the downloaded PDFs under `$TMPDIR/edom-pdf-<pid>/` (R68).
Each lives as long as its buffer, or as long as the host for the directory as a whole.
A run that ends without the host's `Drop` (a crash, `kill -9`) leaves its directory; the
next start removes it (R88, proposed). Copies written by R61 belong to the owner.

The host's per-view memory is bounded by the document: at most `min(pages, 100_000)` page
maps (R76) of at most 2^20 + 1 offsets each (R57), and at most 2^26 characters of text
for the document (R78).

A file PDFKit cannot read gives `Failed` (R56): the buffer stays, shows `unreadable`, and
every motion fails with "This PDF has no text" (R85). A locked (password) PDF is
*unreadable* the same way; edom never asks for a PDF's password. A PDF larger than 1 GiB
is *unreadable* without being parsed (R105).

## 6. Errors

`pdf-error` (`PDF_ERROR`) messages:

- "This buffer does not show a PDF" (any PDF command outside a PDF buffer)
- "<path> is not a regular file", or the file system's message (R2)
- "The PDF is not open yet" or "This PDF has no text" (R20, R28)
- "This PDF has no text to select" (R30)
- "Nothing is selected" (R32)
- "Not found: P" (R36)
- "Nothing has been searched for in a PDF yet" (R38)
- "No link here" (R47)
- "Not an address: <url>", "Not following a <scheme>: link of a PDF: <url>", "Not a file:
  <url>" (R48, R49)
- "No earlier page in this buffer" (R55)
- "A PDF is not written to its own file; :w FILE writes a copy" (R60)
- "<target> exists; give the file's whole name to replace it", "That is the PDF's own
  file", or the broker's copy error (R61)
- "<target> is not a regular file", "File exists (add ! to override)" (R71)
- "A PDF search is at most 1000 characters" (R83, proposed)
- "That place is not in the PDF" (R108)
- "A PDF from a web page is not read again; reload the page for a new one" (R122)
- "No SyncTeX file beside NAME.pdf: compile it with -synctex=1", "A PDF from a web page has
  no SyncTeX file" (R124)
- "That page of the PDF has not been read yet", "No PDF has been Command-clicked", "Not a
  place on the page" (R125)

`bad-input` messages:

- "Not a page number: <text>" (R28)
- "<command> takes a string, not <value>" (R37)

Echo-area messages:

- "Cannot show the PDF: <message>" (R7)
- "Cannot reload the PDF: <message>" (R122)
- "SyncTeX: <file>:<line>", "SyncTeX: no line of the source is here", "SyncTeX: <name> is
  not there" (R125, R128); "SyncTeX: <file>:<line> is not in <PDF>" (R126); "SyncTeX:
  <why>" for a file past a bound or not SyncTeX's (R127)
- "The PDF <url> could not be downloaded: <message>" (R68)
- The host's `Failed` messages (R56), and "the PDF is larger than 1 GiB" (R105,
  proposed)
- "Writing <target>..." (R101, proposed)
- "The PDF <url> could not be downloaded: it is larger than 1 GiB" (R111, proposed), "Too
  many PDFs from <page buffer name>" (R112, proposed)
- The host's `Failed` "the PDF has more than 1000000 pages" (R106, proposed)

## 7. Security

- **Principal.** The owner's key is the principal for every command. `pdf-follow-link` and
  `pdf-save-as` are `external`. The copy in R61 goes through the file broker
  (`Access::Read` on the source, `Access::Write` on the target).
- **Untrusted input.** A PDF's contents (from the web or from a file) are parsed by PDFKit
  in edom's own process, not in WebKit's sandbox (SEC-0099; `docs/threat-model.md`). This
  is bounded as follows:
  - Text reading is bounded per take of events (12 ms, R57) and per page (2^20
    characters).
  - The outline is bounded to 5000 entries.
  - The core bounds matches to 2000.
  - PDFKit runs no JavaScript of a PDF.
  - Pages read: at most 100,000 (R76); text per document: 2^26 characters (R78); links
    per page: 10,000, each URL at most 8,192 bytes (R79); a file: 1 GiB (R105); a search
    pattern: 1,000 characters (R83). All proposed: the code bounds none of these today
    (§10).
  - Boxes and coordinates that are not finite are made harmless (R82), destinations past
    the last page are dropped (R81), and no event can make the core panic (R102).
- **Links (P-07).** The view never follows a link out of the document itself. Its delegate
  reports `Link` instead, and the core applies R48–R50: only `http(s)` links open, with a
  doubt check; `file:` links are always asked about.
- **Names chosen by others.** A downloaded file's name is cleaned by R69. A copy saved into
  a directory uses `clean_download_name` and never replaces an existing file (R61,
  SEC-0101). A buffer name from a URL is cleaned as a title is (R70). A file the owner
  names is replaced only after a yes or with `:w!` (R71).
- **Files.** The download directory is 0700 and each file is 0600 and quarantined. A
  downloaded file is removed with its buffer in every profile, so a private page's PDF
  lasts no longer than its buffer. The host deletes only files directly in its own
  directory (R68), so a `Close` cannot remove an arbitrary path.

- **What each attacker cannot do.**
  - *A PDF file* (from the web, a mail attachment, a repository): it cannot write itself
    or any file (R96); it cannot open another file, launch a program, print or run script
    (R97); a `file:` link is always asked about and an `http(s)` link is checked (R49,
    R50); it cannot take the keyboard (R98) or the leader (R103); every name, title, URL
    and path it chooses is cleaned before it is shown (R70, R80, R99); it cannot make
    edom read more than R76–R79's text, claim more than R106's pages, walk an outline
    past R115, or hold up input beyond R94's unsplit calls; a place it names that is not
    in it goes nowhere (R81, R108, R109); a link drawn as one address and going to another
    is asked about whether it is clicked or followed with `RET` (R114); its text never
    reaches the session file (R107). It *can* exploit a PDFKit parsing bug in edom's
    process (SEC-0099, threat model).
  - *A web page* that serves a PDF: the file goes only into the host's 0700 directory,
    under a cleaned name (R68, R69); its buffer name is cleaned (R70); a PDF of a page
    whose view was destroyed is never shown (R89, R90); the PDF keeps the page's profile
    for its links (R50, R90); a copy the owner saves stays quarantined (R100); it cannot
    fill the disk with one download (R111) or make buffers without end (R112); a private
    page's PDF leaves neither text nor name in the session file (R107) nor its searches in
    the histories file (R118).
  - *A malicious font in a PDF*: drawn by PDFKit and Core Text in edom's process, as the
    PDF itself; its glyph boxes are bounded as any box is (R82).
  - *Another local user*: `$TMPDIR` is per user and the directory is 0700 and its files
    0600 (R68); a directory made there by someone else is never used (R87). *Another
    process of the same user* is out of scope (threat model).
- **Leftovers.** A private profile's PDF is removed with its buffer (R54) and, after a
  crash, at the next start (R88). Its text is never written to the session file (R107).
- **A file rewritten under the buffer** (R121 to R123). *A build, or anyone who can write
  the file*, can show a different PDF in the buffer; that is what following the file is
  for, and it is the owner's file. A file written slowly or left half-written is not taken
  until it is whole (R121), so the view never shows an empty or broken document in place
  of a good one; one PDFKit cannot read keeps the old document (R122). The watcher costs
  one `stat` per followed PDF every 250 ms and reads a file (at most 256 MiB) only when it
  has settled; it never runs on the editor's thread.
- **A SyncTeX file** (R124, R127, R128). *A malicious project* (a repository the owner
  cloned) chooses the `.synctex.gz` beside its PDF: it is parsed by edom, not by a program
  (nothing in it runs), on a thread, bounded in bytes, lines, inputs, records and depth, so
  it can make a search slow by at most the 512 MiB it may unpack to, and fail; never make
  the editor wait or panic. The only thing it chooses that edom acts on is the file a
  backward search opens: a local regular file, opened as `find-file` opens one (no code
  runs, R128; a file opened is not trusted by being opened), its name cleaned before it is
  shown. It could name any file of the owner's that exists (`~/.ssh/config`): the owner
  sees it opened in his editor after his own click, which shows him nothing that he could
  not open himself and sends nothing anywhere. A forward search only moves the PDF's
  cursor.

## 8. Performance

- **Text reading on the main thread** takes at most 12 ms for each `WebViews::take_events`
  call, across all PDF views, give or take one batch of 32 characters' selections (R57).
  No bench measures this. WV-0060 records about 11 µs per character in a debug build,
  about 30 ms for a dense 3000-character page before the per-page budget split (SEC-0099).
  SEC-0099 says the budget is unverified on a real huge page.
- **Core work per event** is not bounded as a time:
  - `set_page` rebuilds the document's line list on every page: O(total lines) per page,
    so O(pages × lines) for a whole document.
  - A search is O(total characters).
  - Rebuilding the buffer text (R18) is O(total characters) and happens once.

  No measurement is recorded in `docs/measurements.md`.
- **Bounds this specification sets** (R94, R95): the unsplit main-thread calls are
  listed in R94; a `Page` event costs O(page characters + document lines) in the core
  and R18 is O(document characters). Today `pdf_fill_text` is O(pages × lines) (§10).
  Writing a copy runs off the editor's thread (R101, proposed). No bench measures any of
  these.
- **Opening a long PDF**: text arrives a few pages at a time, so `G` right after opening
  goes to the last page read so far (WV-0054, "Not done").
- **Following the file** (R121): one `stat` per followed PDF every 250 ms, on the thread
  `edom-pdf-reload`; reading a settled file (at most 256 MiB) there to see that it is
  whole. Nothing on the editor's thread but queuing the `Reload`. Not measured.
- **SyncTeX** (R124, R127): each search reads and parses the whole file on the thread
  `edom-synctex`, O(its unpacked size), keeping one page's records for a backward search
  and a few records for a forward one. Not measured; a 300-page thesis's `.synctex.gz` is
  some megabytes, unpacked some tens.

## 9. Conformance

Tests are in `core/tests/pdf.rs` unless a path is given. `text::` means the unit tests in
`core/src/pdf/text.rs`, and `webview::pdf::` those in `webview/src/pdf.rs`.

| Rule | Test |
|---|---|
| R1 | `a_pdf_file_opens_in_a_pdf_buffer_that_visits_no_file`; `core/tests/system_open.rs::files_open_as_find_file_opens_them_and_pdfs_in_pdf_buffers` |
| R2 | `a_pdf_file_opens_in_a_pdf_buffer_that_visits_no_file` (same buffer again). The error paths are unchecked. |
| R3 | `a_pdf_file_opens_in_a_pdf_buffer_that_visits_no_file`, `a_pdf_buffer_is_in_pdf_view_mode_a_special_mode` |
| R4 | `a_pdf_from_a_page_shows_in_its_place_and_back_returns` (Close with delete). Dropping the hook is unchecked. |
| R6 | `motions_move_the_cursor_over_the_text`, `visual_states_select_and_y_copies_to_the_kill_ring`, `midnight_follows_the_theme_until_toggled` |
| R7 | `a_pdf_file_opens_in_a_pdf_buffer_that_visits_no_file` (Opened, Page). `Failed` is unchecked. |
| R77 | `the_document_never_grows_and_only_the_first_answer_counts` (a page past the count, a second `Opened`) |
| R85 | `the_document_never_grows_and_only_the_first_answer_counts` (a second `Opened`); after `Failed` unchecked |
| R90 | `a_pdf_of_a_page_that_went_makes_no_buffer_and_its_file_goes` |
| R100 | `core/src/fs.rs::tests::a_copy_keeps_the_quarantine` |
| R10–R14 | `text::lines_and_paragraphs_come_from_the_boxes`, `text::paragraphs_of_pdfkit_text` |
| R15, R22 | `text::words_move_over_lines`, `motions_move_the_cursor_over_the_text` |
| R16 | `pages_scrolling_and_the_view` (cursor brought into view) |
| R18 | `a_pdf_file_opens_in_a_pdf_buffer_that_visits_no_file` (text starts and contains) |
| R20 | `motions_move_the_cursor_over_the_text` (reveal Cursor) |
| R21 | `text::columns_keep_on_j_and_k`, `motions_move_the_cursor_over_the_text` |
| R23 | `motions_move_the_cursor_over_the_text` (`G`, `g g`, `2 G`) |
| R24 | `text::paragraph_motions`, `paragraphs_with_counts_and_in_visual_state`, `text::paragraphs_of_pdfkit_text` |
| R25, R26, R27 | `pages_scrolling_and_the_view` |
| R28, R29 (`:N`) | `pages_scrolling_and_the_view` |
| R30–R33 | `visual_states_select_and_y_copies_to_the_kill_ring`, `text::selections_and_their_text` |
| R35–R38 | `text::search_ignores_case_and_crosses_lines`, `search_finds_and_highlights_and_n_goes_on` |
| R40, R41 | `a_click_moves_the_cursor_and_a_drag_selects` |
| R42–R44, R46 (zoom) | `pages_scrolling_and_the_view` |
| R45 | `midnight_follows_the_theme_until_toggled` |
| R46 (position) | `a_pdf_file_opens_in_a_pdf_buffer_that_visits_no_file` (`1/2`) |
| R47, R50, R51 | `links_and_the_outline` |
| R49 | `links_and_the_outline` (the prompt names the path) |
| R52, R54, R55 | `a_pdf_from_a_page_shows_in_its_place_and_back_returns`, `a_pdf_that_was_a_pages_first_navigation_replaces_it` |
| R53 | `a_hook_sees_the_next_pdf_of_a_page_once` |
| R60, R61 | `a_copy_is_written_with_w_and_the_file_stays` (copy to a new file; bare `:w`); `a_file_there_is_replaced_only_with_a_bang_or_a_yes` (directory target, existing target, own file) |
| R62, R71, R29 (`:w!`) | `a_file_there_is_replaced_only_with_a_bang_or_a_yes` |
| R71 (bits, link, leftovers) | `a_replaced_copy_keeps_the_targets_bits_and_follows_a_link` |
| R108, R51 (twins) | `an_outline_entry_past_the_last_page_goes_nowhere_and_twins_are_told_apart` |
| R112 | `a_page_makes_at_most_eight_pdf_buffers` |
| R114 | `a_clicked_link_is_checked_against_its_text_as_ret_is` |
| R118 | `a_private_pages_pdf_searches_leave_no_history` |
| R119 | unchecked (third pass, 2026-11-22) |
| R28 (`bad-input`), R37, R39 | `search_and_goto_page_check_their_arguments` |
| R52 (`document.pdf`), R70 | `a_pdf_buffer_named_by_a_url_shows_nothing_hidden` |
| R72 | `a_click_on_the_zoom_of_the_mode_line_fits_the_width` |
| R73 | `webview::pdf::line_breaks_are_the_cores` (the host's loop in `mac.rs` is windowed) |
| R74, §3 (outside a PDF buffer) | `pdf_commands_are_local_but_following_a_link_and_saving_a_copy` |
| R75 | `a_hook_sees_the_next_pdf_of_a_page_once` (the core's side) |
| Key bindings in §3 | `the_keys_of_a_pdf_buffer_are_its_own` (`j`, `}`, `v`, `/`, `s-c`, `+`, `C-o`) |
| R67 | `webview::pdf::pdf_responses_are_known_by_type_or_by_path` |
| R69 | `webview::pdf::download_names_are_plain`, `webview::pdf::format_characters_are_left_out_of_names` |
| R80 | `outline_titles_are_cleaned` |
| R83 | `a_pdf_search_is_at_most_a_thousand_characters` |
| R99 | `a_links_text_is_shown_cleaned` (a link's text; the `file:` path and `Failed` unchecked) |
| R57 (UTF-16 map) | `webview::pdf::offsets_count_utf16_units` |
| R56–R58, R68 (windowed, `#[ignore]`, run by the owner) | `shell/tests/web.rs::a_pdf_from_a_page_opens_in_a_pdf_buffer_with_a_cursor`, `shell/tests/web.rs::a_pdf_file_opens_in_a_pdf_buffer` |
| R66 (click selects window) | `engine/tests/web_surfaces.rs::a_click_on_a_web_view_selects_its_window` (web view only) |
| R5, R121, R122 | `core/tests/pdf_sync.rs::a_rewritten_pdf_is_shown_again_on_the_same_page` |
| R121, R122 (windowed, `#[ignore]`) | `shell/tests/web.rs::a_pdf_file_rewritten_is_shown_again_where_it_was` |
| R121 | `core/tests/pdf_sync.rs::a_pdf_half_written_is_waited_for`, `core/tests/pdf_sync.rs::without_auto_revert_a_pdf_stays_as_it_was` |
| R122 | `core/tests/pdf_sync.rs::a_reload_the_view_cannot_read_keeps_the_old_document` |
| R123 | `core/tests/pdf_sync.rs::a_pdf_that_could_not_be_read_is_opened_again_when_rewritten` |
| R124 | `core/tests/pdf_sync.rs::without_a_synctex_file_the_search_says_how_to_make_one`, `synctex::a_gzipped_file_reads_as_its_text` |
| R125 | `core/tests/pdf_sync.rs::a_command_click_visits_the_line_that_made_it`, `core/tests/pdf_sync.rs::g_d_in_a_pdf_visits_the_line_at_its_cursor`, `synctex::a_click_finds_the_line_that_made_it`, `synctex::a_click_on_the_second_page_finds_the_input_file` |
| R126 | `core/tests/pdf_sync.rs::forward_search_puts_the_cursor_on_the_line`, `core/tests/pdf_sync.rs::forward_search_during_a_reload_waits_for_the_new_pages`, `synctex::a_line_is_found_in_the_pdf`; edom-latex's run_all_shows_the_pdf_beside_at_point |
| R127 | `synctex::what_is_not_synctex_or_too_big_is_refused`, `synctex::what_unpacks_past_the_bound_stops_there`, `synctex::malformed_records_and_numbers_are_skipped`; `core/tests/pdf_sync.rs::a_hostile_synctex_file_is_refused_or_names_nothing_that_is_not_there` |
| R129 | `core/tests/pdf.rs::images_open_as_a_page_with_their_own_colours`, `core/tests/pdf_sync.rs::a_rewritten_image_is_shown_again` |
| R129, R130 (windowed, `#[ignore]`) | `shell/tests/web.rs::an_image_file_opens_in_an_image_buffer` |
| R128 | `core/tests/pdf_sync.rs::a_hostile_synctex_file_is_refused_or_names_nothing_that_is_not_there`, `core/tests/pdf_sync.rs::a_command_click_visits_the_line_that_made_it` |

`synctex::` means the unit tests in `core/src/pdf/synctex.rs`.

**Unchecked:**

- R5's control-Lisp half.
- R122's host half beyond what `shell/tests/web.rs::a_pdf_file_rewritten_is_shown_again_where_it_was`
  sees (it checks the watcher in the app, the reload in PDFKit and the cursor kept; not the
  scroll kept nor that no frame comes between), and R125's Command-click on a real view (no
  windowed test posts one).
- R8: pages out of order or repeated.
- R9: a mismatch between box and character counts.
- R17 for unarrived pages, and R19.
- R25 without a viewport.
- R26 in visual state.
- `pdf-goto-page`'s prompt (R28).
- R29: `:$`, `:write`, `:sav` and `:saveas`.
- R32 with empty text.
- R34.
- R36's count and wrap with a count above 1.
- R40 on an unarrived page.
- R43's message.
- R48 and R49's error paths.
- R50's doubt prompt.
- R51's empty outline.
- R52's failure path.
- R56's failure messages, locked PDFs and the outline cap.
- R57's budget: no test measures it.
- R58's colours and the reveal geometry.
- R59.
- R62's prompt without an argument.
- R63, R64.
- R75 on the host's side (`pdf_close(0)` destroys nothing).
- R65 (implicitly exercised, since all core tests run without a host).
- R66's PDF-view click (WV-0061: no test posts one) and the WV-0063 key monitor for PDF
  views.
- R68's directory mode, quarantine and removal on host exit.
- §7's 2000-match cap.
- R76–R105 but R77, R90 and part of R85 (above). The core-side ones a headless test can
  check: R80 (an outline title with U+202E),
  R82 (a NaN box), R83, R84, R85 (`Opened` after `Failed`; the motion's message after
  `Failed`), R91, R95 (a timing under
  `EDOM_TIMING`, decision 0153), R99, R102 (a property test over `PdfEvent`), R103
  (`describe-key` of `SPC` in a PDF buffer), R104. The host-side ones (R76, R78, R79,
  R81, R86–R89, R92–R94, R96–R98, R100, R101, R105) need the windowed tests or a
  source check (`grep` for `writeToURL:` in `webview/src/mac.rs` for R96).
- R70's ellipsis: `core/src/unicode.rs::a_title_loses_what_disguises_it_and_is_cut`
  checks `shown_name` itself, not a PDF buffer's name.
- R107: `core/tests/pdf.rs::no_pdf_is_kept_in_the_session_as_its_text` (both sources;
  the restore of the path as a PDF buffer is R1's visit, untested here).
- R106, R109 to R111, R113, R115 to R117, added by the second hardening pass (2026-11-21):
  no test (R108, R112, R114 and R118 were tested in the third round). The core-side ones a
  headless test can check: R110 (an allocation count or a bound under `EDOM_TIMING`), R116
  (the `Close` after `Taken`).
- R119, added by the third hardening pass (2026-11-22): no test.
- R120, added by the fourth hardening pass (2026-11-22): no test. A headless test can
  check it: a `Download` PDF buffer, a query under `with_principal`, refused, then allowed
  with a `page` grant, and refused again for a `private` profile.
  The host-side ones (R106, R109, R111, R113, R115, R117) need the windowed tests or a
  source check.

### Tests to tag

None: every test the table cites carries its `spec:` comment.

## 10. Divergences

Rules marked *proposed* (R76, R78, R79, R84, R88, R101's exclusive create and
no-partial-file, R104's layout half, R105, R106, R111 to R113, R115, R117, R118) set limits or behaviour the code does not have
yet; their limits are this specification's choice, for the owner to confirm. The others
below are places where the code does something else.

- **R76, R78** (no page or text bound): `webview/src/mac.rs:7575-7616` reads every page up
  to `page_count`; only the per-page cut of 2^20 characters exists
  (`webview/src/mac.rs:8186`). A PDF of a million small pages makes the host read them
  all and the core keep them all.
- **R79** (no link bound): `webview/src/mac.rs:7262-7320` keeps every `Link` annotation of
  a page, with a URL of any length.
- **R81** (destinations not checked): `webview/src/mac.rs:7239-7251` passes
  `indexForPage:`'s answer through, `NSNotFound` included; the outline then shows
  "p. 9223372036854775808" and a reveal names a page that is not there (and see R108,
  R109: nothing on either side stops it).
- **R82** (unusable boxes): `webview/src/mac.rs:8231-8236` casts PDFKit's `f64` rectangle
  to `f32` unchecked (a value beyond `f32::MAX` becomes ∞), as do the link rectangles
  (`webview/src/mac.rs:7279-7284`), and `core/src/pdf/text.rs:27-29` counts a NaN box as
  non-empty, so it joins lines and links. `webview/src/pdf.rs:81-82` implements `Eq` for
  `PdfViewEvent` on the claim "the boxes are never NaN", which nothing enforces.
- **R84**: `core/src/pdf/mod.rs:516-527` sends every selection range and every match range
  in each `Show`; a linewise selection of a whole long document makes one `PDFSelection`
  per line on the main thread per `Show` (`webview/src/mac.rs:7802-7840`).
- **R85**: the host's second `Opened` and an `Opened` after `Failed` are now ignored, and no
  `Page` is taken before `Opened`; but in *unreadable* `core/src/pdf/mod.rs:822-828`
  (`pdf_motion`: `doc.opened` is false after `Failed`) and `:987-989` (`pdf_goto_page`:
  no pages) still answer "The PDF is not open yet" where §5 says "This PDF has no text".
- **R88**: `shell/src/web.rs:93-99` removes only this pid's directory and
  `shell/src/web.rs:190-196` removes it in `Drop`, which a crash skips.
- **R89**: `webview/src/mac.rs:1462-1493` (`WebViews::destroy`) ends the view's ordinary
  downloads but not `shared.pdf.downloads`; the PDF download goes on and
  `webview/src/mac.rs:7100-7127` reports it for a view that is gone. (When this is fixed:
  `PdfDownload::ended` records a download by its position in `downloads`, which is stable
  only while nothing but `take_events` removes entries.)
- **R95**: `core/src/pdf/mod.rs:644-670` filters every line for every page (O(pages ×
  lines)), `core/src/pdf/text.rs:392-398` rebuilds the whole line list for each page, and
  `core/src/pdf/text.rs:366-368` counts arrived pages by a scan on every `Page`.
- **R97**: `webview/src/mac.rs:7002-7030` implements only `PDFViewWillClickOnLink:withURL:`;
  what PDFKit's defaults do for a remote go-to or a named print action is unverified.
- **R120**: `web_refuse_reading` asks only about web pages and their field-edit buffers
  (`reading_page_of`, `core/src/web/reading.rs:37-42`): a PDF buffer made from a page,
  `private` included, is read by any principal (`buffer-substring`, `search`) without a
  grant, though its `PdfSource::Download` (`core/src/pdf/mod.rs:83-89`) knows its URL and
  profile. Found by reading (fourth pass, 2026-11-22).
- **R100**: resolved again (browser security round, 2026-11-22): the merge of the third
  round made every copy `RealFs::copy_file`'s, which read and wrote the bytes and so
  dropped the extended attributes, and a PDF copy lost the download's quarantine. The
  copy is now `std::fs::copy` (on macOS `fcopyfile` with `COPYFILE_ALL`) onto the name
  made with `O_EXCL`, before it is linked in; tested by
  `core/src/fs.rs::tests::a_copy_keeps_the_quarantine` (a new copy and a replaced file).
  macOS may stamp the copy's quarantine with its own time and agent; the flags and the
  download's UUID stay.
- **R71 (reopened, second pass)**: resolved (third round, 2026-11-22) by
  `FileAccess::replace_with_copy` (`core/src/fs.rs`): (a) to (d) below no longer hold; a
  crash between the copy and the rename still leaves the hidden `.NAME.edom-PID-N.tmp`, as
  `write_atomic` would. As found: R71 says a replaced target is written as `write_atomic`
  writes it; `core/src/pdf/mod.rs:1215-1229` copies to `<target>.edom-copy-<pid>` and
  renames that over the target instead. So (a) the target takes the source's permission
  bits, not its own (`std::fs::copy`, `core/src/fs.rs:775-783`, copies the mode: a
  downloaded PDF's 0600, or the owner's source file's); (b) a symbolic link at the target
  is replaced by a file, where `write_atomic` follows it; (c) neither the file nor the
  directory is flushed before the rename; (d) the temporary name is fixed per process and
  removed first without a check, and a crash between copy and rename leaves it.
- **R101**: `core/src/pdf/mod.rs:1176-1236` copies on the editor's thread (RealFs's
  `copy_file` is `std::fs::copy`, the trait's default reads the whole file);
  `core/src/fs.rs:775-783` checks for a file at the target and then copies with
  `std::fs::copy`, which is not exclusive (a race), and leaves a partial file when the
  copy fails part way.
- **R104**: `core/src/pdf/mod.rs:606` records a `Scale` but keeps a set zoom, so after a
  pinch the mode line shows the old zoom and `+` steps from it; the host observes no
  display-mode change (`webview/src/mac.rs:7463-7466` observes page and scale only), so a
  change from PDFKit's context menu (R113) leaves `continuous` wrong.
- **R105**: `webview/src/mac.rs:7410-7419` hands any file to `initWithURL:`.
- **R70**: `core/src/unicode.rs:236-238` appends U+2026 after the 200th character, so a
  name cut there has 201 characters; R70 says "at most 200".
- Resolved (leftovers): R69 (leading dots and spaces stripped), R80 (titles cleaned when
  `Opened` arrives), R83 (a search past 1000 characters refused), R99 (a link's text, a
  `file:` path and the host's `Failed` message cleaned with `shown_name(_, 2000)`).

Found by the second hardening pass (2026-11-21):

- **R107: resolved on 2026-11-22 (branch `data-and-packages`)**: `saved_content` keeps a
  file's PDF as `SavedContent::File` of its path and a download, in any profile, not at
  all. The text as found:
- **R107 (a PDF's text is written to the session file)**: `core/src/session.rs:1019-1066`
  (`saved_content`) has no case for PDF buffers: a PDF buffer is no page, no directory
  and visits no file (R3), so it falls through to `SavedContent::Text` with the text of
  R18. Every PDF's extracted text up to 256 KiB (`SESSION_TEXT_LIMIT`), a private page's
  PDF included, is written to the session file, and a longer one is kept as `TooLarge`
  under its name; at the next start it comes back as an ordinary text buffer named like
  the PDF. `spec/core/session.md` says nothing of PDF buffers.
- **R108**: resolved (third round, 2026-11-22): `pdf_goto_place` refuses a page index not below the page count with "That place is not in the PDF". As found: `core/src/pdf/mod.rs:1004-1014` (`pdf_goto_place`) sets
  `PdfReveal::Page { page, .. }` for any page index the outline or a link gives.
- **R109**: `webview/src/mac.rs:7886` (`pdf_reveal_caret`) and `:7927` (`pdf_go_to`) send
  the core's page index to `pageAtIndex:` unchecked; with R81 and R108 open, an outline
  entry of a crafted PDF reaches it with `NSNotFound`.
- **R110**: `core/src/pdf/text.rs:873-895` builds a `Vec<char>` and a
  `Vec<Option<Cell>>` of the whole document (about 28 bytes a character) for every search
  and every `n` or `N` (`core/src/pdf/mod.rs:923`).
- **R111**: `webview/src/mac.rs:7074-7127` (`PdfDownload`) sets no limit on what a
  download writes; a page navigating its main frame to an endless PDF fills `$TMPDIR`
  without a question.
- **R112**: resolved (third round): at most `PDFS_PER_PAGE` (8) alive per page (`PdfDoc::from_page`). As found: `core/src/pdf/mod.rs:695-765` (`pdf_arrived`) makes a buffer for every
  arrival, with no count per page.
- **R113**: nothing overrides the view's `menuForEvent:` (the delegate,
  `webview/src/mac.rs:7002-7030`, is all edom adds), so PDFKit's own context menu
  applies, with its display modes, zoom, Copy and, over a selection, the system's
  "Look Up" and "Search With".
- **R114**: resolved (third round): a `Link` event is checked against the text of the first link to that URL from the page in view (`PdfText::link_text_for_url`), and asked about when no arrived page has one. As found: `core/src/pdf/mod.rs:635-636` follows a clicked link with empty text, and
  `core/src/link_check.rs:32` doubts nothing when the text names no host; so a link drawn
  as "https://bank.example" that goes elsewhere opens at once on a click, while `RET` on
  it asks.
- **R115**: `webview/src/mac.rs:7334-7362` stops at 5000 *kept* entries; nodes without a
  label or a destination are walked without a bound and pushed one level deeper each,
  so an outline of millions of empty nodes (or a cycle, if PDFKit's tree can have one)
  holds the main thread while the document opens.
- **R117**: `webview/src/mac.rs:7681-7683` asks for the selection's whole `string` after
  every drag to see whether it is blank.
- **R118**: resolved (third round): a private download's `pdf-search` prompt keeps no history. As found: the prompt of `pdf-search` (`core/src/pdf/mod.rs:1755`) records every answer
  in the shared `pdf-search` history, whatever the buffer's profile.
- **R51 (duplicate headings)**: resolved (third round): a second heading of one nested label is offered as `LABEL (2)`, and so on. As found: `core/src/pdf/mod.rs:1256` finds the chosen candidate by
  its label, so two outline entries with the same nested label both go to the first's
  place.

Found by the third hardening pass (2026-11-22):

- **R119**: the PDF directory is `$TMPDIR/edom-pdf-<pid>` (`shell/src/web.rs:93-99`), the
  files in it are referred to by path only, and `pdf_save_as` copies from
  `source.path()` (`core/src/pdf/mod.rs:1266`), so a file the system's cleaning removed
  makes the save fail with the copy's I/O error. Whether PDFKit's document still draws its
  pages after the file is gone is unverified. Found by reading.

Found with R121 to R128 (2026-11-25):

- **R122** (no frame between, unverified): `pdf_reload` (`webview/src/mac.rs`) swaps the
  document, restores the display mode, the zoom and the clip view's origin within one turn
  of the run loop, so nothing is committed between; whether PDFKit draws the new pages'
  tiles before they are first shown (a flash of white tiles over the old place) is not
  known: no windowed test has looked. Keeping the old view until the new one has drawn is
  the fallback if it flickers.
- **R122** (the scroll kept by its offset): the scroll position is kept as the clip view's
  origin, not as a place in the document; when pages before the one in view grow or
  shrink, the view shows the same height of the document, not the same text (pdf-tools
  keeps the page instead).

### Ninth pass (2026-11-24)

- **R120** is still open and still has no test: `reading_page_of`
  (`core/src/web/reading.rs:36-42`) knows web pages, readers and field-edit buffers only,
  so a PDF buffer made from a page, `private` included, is read by any principal. Its
  test, when written, MUST send its queries through the Lisp host (a sandboxed package, a
  guarded package's timer in the owner's runtime and remote control's `eval`), since the
  host is where a page's reading was lost before
  ([browser-security D42](browser-security.md#D42)). Found by reading.
