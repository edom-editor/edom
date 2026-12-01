# Buffers and text

## 1. Scope

This part specifies the content of a text leaf (a buffer's text): the rope that holds it,
the positions that address it and their units (characters, bytes, UTF-16 code units,
lines, cells), point, the marks that follow edits (window points, the Emacs mark and mark
ring), text properties (including `face` and `read-only`), ranges (overlays) and the edit
journal kept for language clients, the faces the `face` property names, read-only
buffers and read-only text, concealed text, the control Lisp's view of positions
(1-based) and its text queries (lines, searches, overlays), and how long lines are
treated.

It is not responsible for:

- the node tree, documents and the rendered form of a buffer (`spec/core/tree.md`);
- how a batch of operations becomes a transaction, revisions as seen by the log, the undo
  tree and the modified flag's bookkeeping (`spec/core/transactions.md`);
- reading and writing files, line endings on disk and encodings (`spec/core/files.md`);
- windows, their points and scroll positions as window state (`spec/core/windows.md`;
  here only the marks those use);
- soft wrapping (`visual-line-mode`) beyond what bears on long lines, syntax
  highlighting, themes, and how the engine shapes and draws text.

## 2. Terms

- **Character**: a Unicode scalar value (U+0000 to U+10FFFF without the surrogates). A
  Rust `char`, a Racket character.
- **Position**: an offset into a buffer's text counted in characters. In Rust and on the
  wire, 0-based: `0 ..= len`, where `len` is the number of characters (`point-max` on
  the wire). In the control Lisp and elisp-lite, 1-based: `1 ..= len + 1`.
- **Range** `[start, end)`: half-open, in positions, `start <= end`.
- **Line**: the text between two line feeds (U+000A), or between the start or end of the
  text and the nearest line feed. Lines are numbered from 0 in Rust and from 1 in the
  Lisp and on screen. An empty text has one line; a text ending in a line feed has an
  empty last line after it.
- **UTF-16 column**: an offset into a line counted in UTF-16 code units (a character
  above U+FFFF counts 2), as the Language Server Protocol counts.
- **Cell**: a column of the monospace grid; a character takes 0, 1 or 2 cells, a tab up
  to the next multiple of `TAB_WIDTH` (8) cells from the start of its row.
- **Point**: the buffer's insertion position.
- **Mark** (buffer mark): a position the buffer moves through its edits, named by a
  `MarkId` (a `u32`, never reused within the buffer). The windows' points and the Emacs
  mark are marks.
- **Text property**: a pair (name, value) carried by a character. The value is a protocol
  `Value` (integer, string, boolean, list); nil, the empty list, is "no property".
- **Span**: a maximal run `[start, end)` of characters carrying the same non-nil value for
  one property name.
- **Range (overlay)**: a `TextRange` of a buffer: an id, `[start, end)`, an owner, an
  optional face, a value and an optional `after` string; it follows edits but is not text.
- **Journal**: the list of edits a language client asked the buffer to keep, in lines and
  UTF-16 columns.
- **Raw edit**: a change of the text made with `replace_all`, `replace_rope`,
  `splice_raw`, `set_prop_raw` or `mirror_replace`, which no transaction records.
- **Long line**: a line of more than 4,096 characters (`LONG_ROWS` in the core,
  `LONG_LINE` in the engine).

## 3. Interface

### Rust (`edom_core`, re-exported through `edom_api` where marked)

`Buffer` (`edom_api`):

| Item | Contract |
|------|----------|
| `id() -> BufferId` | The buffer's id, which is its text leaf's node id (`spec/core/tree.md`). |
| `text() -> String` | The whole text, copied. |
| `rope() -> &Rope` | The text without copying (ropey 1.6, built without its default features: lines break at LF only). |
| `len_chars() -> usize` | The number of characters: the largest valid position. |
| `point() -> usize` | Point, `0 ..= len_chars()`. |
| `rev() -> u64` | The revision (R6). |
| `char_at(pos) -> Option<char>` | The character at `pos`; `None` at or past `len_chars()`. |
| `substring(start, end) -> Result<String>` | The text of `[start, end)`; `out-of-range` otherwise (R3). |
| `len_lines()`, `line_of(pos)`, `line_start(line)`, `line_end(line)` | Lines, 0-based (R9 to R11). |
| `prop_at(pos, name)`, `props_at(pos)`, `prop_names()`, `prop_spans(name)`, `props()` | Text properties (R17). |
| `ranges() -> &[TextRange]` | The buffer's ranges, in the order added. |
| `is_read_only()`, `is_concealed()` | R27, R33. |
| `is_modified()`, `content_state()`, `saved_state()`, `set_saved_state()` | The modified flag (R8; bookkeeping in `spec/core/transactions.md`). |
| `line_rows(line, width)`, `line_rows_shared(line, width)` | The rows of a line at `width` cells, wrapped whether or not `visual-line-mode` is on (R44). |
| `replace_all(text)`, `splice_raw(start, end, text)`, `set_prop_raw(start, end, name, value)` | Raw edits (R7). |
| `set_point(pos)` | Moves point to `min(pos, len_chars())` (R54). |
| `parsed(text, language) -> Buffer` | A buffer of no editor, parsed, for tests. |
| `check_invariants() -> Result<(), String>` | R45, for tests. |

`Recorder` (handed to `Editor::edit`'s closure; `spec/core/transactions.md`):
`insert(pos, text)`, `delete(start, end)`, `set_point(pos)`, `set_prop(start, end, name,
value)`, `buffer()`. Each validates as R3, R26 and R28 to R31 say.

`Editor`:

| Item | Contract |
|------|----------|
| `set_buffer_read_only(id, on)` | R27; `unknown-buffer` for an id that is no buffer. |
| `replace_buffer_text(id, text, point)` | Raw `replace_all` and point set to `min(point, len)`; not a transaction. |
| `set_point(id, pos)` | A transaction of source `native` that only moves point (`out-of-range` past `len`). |
| `add_range(buffer, start, end, owner, face, value) -> Result<RangeId>` | R20. |
| `set_range_after(buffer, id, after) -> bool`, `remove_range(buffer, id) -> bool`, `clear_ranges(buffer, owner)`, `ranges(buffer)`, `ranges_at(buffer, pos)` | R20 to R22. |
| `journal_start`, `journal_stop`, `journal_take -> Option<JournalTake>` (`edom_api` through `Ed`) | R23 to R25. |
| `mark(buffer)`, `mark_active`, `mark_ring`, `push_mark(buffer, pos, activate)`, `activate_mark`, `deactivate_mark`, `region_bounds`, `use_region_p`, `transient_mark_mode` | R14 to R16. |
| `define_face(spec)`, `lisp_define_face(spec)`, `face_specs()`, `face_table()`, `faces()`, `face(name)` | R35 to R39. |

Free functions (`edom_api`): `line_pos(rope, pos) -> LinePos` and `char_pos(rope, LinePos)
-> usize` (R12, R13). Constants: `READ_ONLY` (`"read-only"`, the error kind),
`READ_ONLY_PROP` (`"read-only"`, the property name), `wrap::TAB_WIDTH` (8),
`wrap::LONG_ROWS` (4,096), `region::MARK_RING_MAX` (16), `lisp_text::REGEXP_MAX_LEN`
(65,536 bytes), `lisp_text::SEARCH_BUDGET` (100 ms), `lisp_text::SEARCH_TOO_LONG`
(`"search-too-long"`).

### Protocol (docs/reference/protocol.md)

Operations `insert`, `delete`, `set-point`, `set-prop` (§7 `ops`); queries
`buffer-substring`, `point`, `point-max`, `char-after`, `rev`, `text-property`, `region`,
`search`, `looking-at`, `looking-back`, `forward-line`, `line-end`, `line-number`,
`count-lines`, `overlay` (§7 `query`). All positions 0-based characters.

### Commands

| Command | Effect | Keys (layer `global`) | Contract |
|---------|--------|------|----------|
| `set-mark-command` | local | `C-SPC`, `C-@` | R15. |
| `exchange-point-and-mark` | local | `C-x C-x` | R15. |
| `mark-whole-buffer` | local | `C-x h` | R15. |
| `mark-word` | local | `M-@` | R15. |
| `transient-mark-mode` | (global mode) | none | R16. |
| `insert-char` | reversible | `C-x 8 RET` | R42. |
| `describe-face` | pure | none | R40. |
| `list-faces-display` | local | none | R41. |
| `overlay-make`, `overlay-face`, `overlay-after-string`, `overlay-delete` | local | none | R50; run by the control Lisp's runtime. |

### Settings

| Setting | Type | Default | Who sets it |
|---------|------|---------|-------------|
| `case-fold-search` | bool, buffer-local allowed | `#t` | anyone through `setopt`; a buffer's own value through `setq-local` |

### Lisp (control Lisp, `lisp/control/main.rkt`)

`point`, `point-min`, `point-max`, `goto-char`, `insert`, `delete-region`,
`buffer-substring`, `char-after`, `char-before`, `get-text-property`,
`put-text-property`, `remove-text-properties`, `add-face-text-property`, `defface`,
`make-overlay`, `overlay-put`, `overlay-get`, `move-overlay`, `delete-overlay`,
`overlay-start`, `overlay-end`, `line-beginning-position`, `line-end-position`,
`line-number-at-pos`, `count-lines`, `forward-line`, `bolp`, `eolp`, `bobp`, `eobp`,
`re-search-forward`, `re-search-backward`, `looking-at`, `looking-back`. Their positions
are 1-based (R46).

## 4. Behaviour

### Text and positions

- **R1** A buffer's text MUST be a sequence of characters. Every position in the Rust API
  and the protocol MUST count characters from 0; no API of this part takes a byte or
  UTF-16 offset as a position except `char_pos` (R13).
- **R2** Valid positions MUST be `0 ..= len`. A range MUST satisfy `start <= end <= len`.
- **R3** A position or range outside R2 given to `substring`, `insert`, `delete`,
  `set-point`, `set-prop`, `char-after`, `text-property`, `position-at` or the text
  queries of R47 to R49 MUST fail with `out-of-range` and change nothing. A wire position
  that does not fit `usize` MUST be treated as `usize::MAX`, so it is out of range for any
  buffer.
- **R4** `char-after POS` with `POS = len` MUST answer nil; `char_at(pos)` MUST answer
  `None` for `pos >= len`.
- **R5** An `insert` of the empty string, a `delete` or `set-prop` of an empty range, and
  a `set-prop` of nil on characters none of which carry `name` MUST succeed and record no
  change. They MUST NOT be refused by R27 (an empty insert or delete is accepted before
  the read-only check; `set-prop` of nil: R57).
- **R6** `rev` MUST start at 0 and increase by exactly 1 for every batch applied to the
  buffer (including a batch that only moves point), every undo and redo step that
  changes it, every raw edit that changes it (`replace_all`, `replace_rope`, `splice_raw`,
  `mirror_replace`, `set_prop_raw` on a non-empty clamped range), and nothing else. A
  rejected batch MUST leave `rev` unchanged. (When the log bumps it:
  `spec/core/transactions.md`.)
- **R7** A raw edit MUST NOT be recorded in the undo log and MUST NOT be used on text with
  an undo history. `replace_all` and `replace_rope` MUST drop every text property and
  every range, clamp point and marks to the new length, and put the journal into the
  "full" state (R25). `splice_raw(start, end, text)` MUST keep point where it was when it
  was before `start`, shift it by `len(text) - (end - start)` when it was at or after
  `end`, and otherwise leave it where R18 puts it. `mirror_replace` MUST clamp its range
  to the text, MUST ignore read-only (R27), and MUST keep point's offset from `start`
  when point was in `[start, end]`, as far as the new text goes.
- **R7a** A revert (`revert-buffer`, auto-revert) replaces only the part between the common
  prefix and suffix, as one recorded edit (spec/core/files.md R24), and MUST keep the
  buffer's ranges: one in the part kept follows its text, and one that overlaps the part
  replaced keeps each end as point would (R24 of files: in the part kept, at its text; in
  the part replaced, its line and column as near as the new text allows),
  instead of shrinking to where the part was. (Text properties in the replaced part go
  with it.)
- **R8** `is_modified()` MUST be `content_state != saved_state`; undoing back to the
  saved content MUST clear it and retyping equal text MUST NOT (bookkeeping:
  `spec/core/transactions.md`, saving: `spec/core/files.md`).

### Lines

- **R9** Lines MUST break at U+000A only: U+000D, CR LF (as two characters), U+0085,
  U+2028 and U+2029 MUST NOT end a line. (A file's CRLF endings are removed on load:
  `spec/core/files.md`.)
- **R10** `len_lines()` MUST be one more than the number of line feeds. `line_of(pos)`
  MUST clamp `pos` to `len` and answer the 0-based line holding it; a line feed belongs
  to the line it ends.
- **R11** `line_start(line)` MUST clamp `line` to the last line and answer the position
  of its first character. `line_end(line)` MUST answer the position of the line feed
  ending `line`, or `len` for the last line and any `line` past it.

### UTF-16 positions

- **R12** `line_pos(rope, pos)` MUST clamp `pos` to `len` and answer `(line, character)`:
  the 0-based line of R10, and the number of UTF-16 code units from the line's start to
  `pos`. Values above `u32::MAX` MUST saturate to `u32::MAX`.
- **R13** `char_pos(rope, (line, character))` MUST clamp `line` to the last line and
  answer the position `character` UTF-16 code units into it; a `character` at or past
  the line's end (before its line feed) MUST answer the line's end. For every position
  `p`, `char_pos(line_pos(p)) = p`.

### Point and marks

- **R14** Edits MUST move point and marks as follows, for an insertion of `n` characters
  at `pos`, and a deletion of `[start, end)`:
  - point: `pos <= point` moves it right by `n` (point advances over text inserted at
    it);
  - a mark: `pos < mark` moves it right by `n`; text inserted at the mark leaves it
    before the text (Emacs's `window-point-insertion-type` nil);
  - point and marks under a deletion: at or after `end`, moved left by `end - start`;
    in `(start, end)`, moved to `start`; at or before `start`, unchanged.
  `add_mark` and `set_mark` MUST clamp their position to `len`. A rolled-back batch MUST
  restore point and every mark to what they were before it. Undo and redo move marks
  as the edits they replay do.
- **R15** Each buffer has at most one Emacs mark, a buffer mark, and a mark ring of at
  most `MARK_RING_MAX` (16) earlier marks, newest last:
  - `push_mark(buffer, pos, activate)` MUST make a new mark at `pos` (clamped), push the
    old mark (if any) onto the ring, drop the oldest when the ring then holds 17, and set
    the active flag to `activate`.
  - `set-mark-command` with no prefix argument MUST push a mark at point, activate it and
    say `Mark set`; run again at once (`last-command` is `set-mark-command`) with the mark
    active and at point, it MUST deactivate the mark, keep it, and say `Mark
    deactivated`. With a prefix argument it MUST move point to the mark, deactivate it,
    put the mark at the far (oldest) end of the ring and make the newest ring entry the
    mark; without a mark it MUST fail with `No mark set in this buffer`. In evil's normal
    state in the current buffer it MUST start a visual selection instead, and in visual
    state end it.
  - `exchange-point-and-mark` MUST swap point and the mark and activate the mark unless a
    prefix argument is given; without a mark, `No mark set in this buffer`; with a visual
    selection it MUST run `evil-visual-exchange-ends`.
  - `mark-whole-buffer` MUST push an active mark at `len` and put point at 0 (in evil's
    normal, visual or visual-block state it MUST run `select-whole-buffer`).
  - `mark-word` MUST push an active mark at the end of the next N words (prefix argument
    N, default 1, negative backwards) leaving point; with the mark active and either
    `last-command` = `mark-word` or `use-region-p`, it MUST move the existing mark N
    words further instead.
  - `region_bounds` MUST answer `(min(point, mark), max(point, mark))` whether or not the
    mark is active, and fail with `bad-input` "The mark is not set now, so there is no
    region" without a mark.
  - A removed buffer's marks MUST be forgotten.
- **R16** With `transient-mark-mode` on (the default), the region MUST count as active
  only while the mark is active. The mark MUST be deactivated by: `C-g`; the end of an
  outermost command during which the log gained a transaction for the buffer; a Lisp
  batch editing the buffer; and turning evil on (an active, non-empty region then becomes
  a visual selection). `use_region_p` MUST be true for an active non-empty region or a
  visual selection. The protocol's `region` query MUST answer the selection
  `Editor::selection_in` reports: a visual selection, or the active region (Divergence
  D3).

### Text properties

- **R17** For each property name the buffer MUST keep a list of spans that is sorted,
  disjoint, made of non-empty spans with non-nil values, inside `[0, len]`, and merged
  wherever two spans touch with equal values; a name with no spans MUST NOT be listed.
  Two buffers' properties are equal exactly when every character carries the same
  properties. `prop_at(pos, name)` MUST answer the value of the span holding `pos`;
  `props_at` and `prop_names` MUST list names in byte-wise ascending order.
- **R18** An insertion of `n > 0` characters at `pos` MUST shift every span at or after
  `pos` right by `n`. A span with `start < pos < end` MUST grow by `n` (the new text
  inherits it) for an insertion by `insert`; text inserted at a span's `start` or `end`
  MUST NOT carry it. When undo re-inserts deleted text, the text MUST carry exactly the
  properties it carried when deleted (a span around the insertion is split, not grown).
- **R19** A deletion MUST remove the deleted characters' properties, clip spans across
  its edges, shift later spans left, and merge spans the deletion brings together. `set
  name value [start, end)` MUST replace whatever `name` was on the range (nil removes it)
  and record what was there, so that undo puts back exactly that.

### Ranges (overlays)

- **R20** `add_range` MUST clamp `start` to `[0, len]` and `end` to `[start, len]`, give
  the range an id one more than the last id any range of this editor was given (ids are
  never reused within the editor), and keep it after the buffer's other ranges. It MUST
  fail with `unknown-buffer` "No buffer N" for an id that is no buffer.
- **R21** An insertion of `n` characters at `pos` MUST move a range whose `start >= pos`
  right by `n` (so text inserted at an empty range goes before it), grow one with `start
  < pos < end` by `n`, and leave one with `end <= pos` alone. A deletion MUST move each
  end as R14 moves a mark under deletion; a range covered by the deletion becomes empty
  at `start` and MUST stay until its owner removes it. Undo and redo move ranges as
  edits do. Ranges MUST NOT be recorded in the undo log, MUST NOT be saved, and MUST be
  dropped by `replace_all` and `replace_rope`.
- **R22** `ranges_at(buffer, pos)` MUST answer the ranges with `start <= pos < end`, and
  the empty ranges with `start = end = pos`. `clear_ranges(buffer, owner)` MUST remove
  exactly the ranges whose owner equals `owner`. `remove_range` and `set_range_after`
  MUST answer whether such a range existed. A copy of a buffer (`Clone`) MUST keep its
  ranges.

### The journal

- **R23** While a journal is kept (`journal_start` until `journal_stop`), every insertion
  MUST append `(start = end = line_pos(pos), text)` and every deletion `(line_pos(start),
  line_pos(end), "")`, both computed on the text before the edit; a replacement is a
  deletion then an insertion. Every edit counts, whoever made it (keys, Lisp, undo,
  raw edits other than `replace_*`). `journal_start` on a buffer that keeps one MUST keep
  it unchanged.
- **R24** Once the journal holds 1,024 edits, or the inserted text appended since the
  last take exceeds 1,048,576 bytes (UTF-8), it MUST drop its edits and become "full",
  and stay full until taken.
- **R25** `journal_take` MUST answer `None` without a journal, `Full` when it is full
  (including after `replace_all`/`replace_rope`), and otherwise `Edits` in the order they
  happened; it MUST then empty the journal. A copy of a buffer MUST NOT keep a journal.

### Read-only

- **R26** Validation order for `insert` and `delete` MUST be: range (R3), then emptiness
  (R5), then the buffer's read-only flag (R27), then the `read-only` property (R28 to
  R30). `set-prop` checks the range, emptiness, whether it is a removal nothing carries
  (R57), and the buffer's flag; the `read-only` property does not guard `set-prop`.
- **R27** A buffer with the read-only flag MUST refuse `insert`, `delete` and `set-prop`
  with `read-only` "Buffer is read-only"; the whole batch is then refused
  (`spec/core/transactions.md`). `set-point` MUST still succeed. A key that types into it
  MUST say `read-only: Buffer is read-only` in the echo area.
- **R28** Characters carrying the text property `read-only` (any non-nil value but `#f`,
  R58) are read-only text. An `insert` at `pos` strictly inside a span of it
  (`start < pos < end`) MUST fail with `read-only` "Text is read-only", unless `pos` is
  point: then point MUST move to the span's `end` and the text MUST be inserted there.
  An insertion at a span's `start` or `end` MUST be allowed and MUST NOT carry the
  property (R18).
- **R29** A `delete` of `[start, end)` that overlaps read-only text MUST delete only the
  pieces of the range outside it, from the last piece to the first, each as one change;
  when no piece is left it MUST fail with `read-only` "Text is read-only".
- **R30** Removing or changing the `read-only` property MUST be allowed (it is a
  `set-prop`), and undo MUST put it back as any property.
- **R31** An operation in an `ops` batch that is not a text operation, given to the
  text-edit path, MUST fail with `bad-message` "`OP` is not an operation on text".

### Concealed text

- **R32** A concealed buffer (a secret prompt's input, SEC-0078) MUST be drawn with one
  bullet per character.
- **R33** On a concealed buffer the queries `buffer-substring`, `char-after`,
  `text-property`, `document`, `element-by-id`, `search`, `looking-at`, `looking-back`,
  `elements`, `forward-line`, `line-end`, `line-number`, `count-lines`, `overlay`, and
  `text` / `node` naming it or a node in it, MUST fail with
  `effect-denied` "this buffer holds a secret being typed: its text is the prompt's
  alone". `point`, `point-max` and `rev` MUST be answered (see Security).

### Faces

- **R34** The `face` text property's value, when a string, names a face; the engine MUST
  draw the characters in that face's colours over the syntax highlighter's, and a name
  the face table lacks MUST leave the text as the highlighter drew it. One face per
  character: there is no merging of faces on text. A range's face that is `error`,
  `warning`, `info`, `hint`, `input-pending` or the spelling face MUST be drawn as an
  underline; a range's face with a foreground colours its text and one with a background
  fills behind it. An `after` string MUST be drawn after a non-empty range's last
  character.
- **R35** A face name MUST be non-empty and made of ASCII letters, digits, `-`, `_`, `/`
  and `.`; another MUST be refused with `bad-input` (R55 for the message).
- **R36** The faces in force MUST be, in this order: the core's (the syntax faces,
  `diff-added`, `diff-removed`, `diff-hunk-heading`, `diff-file-heading`,
  `section-heading`, `shadow`, `transient-key`, `transient-value`, `match`, `mode-line-error`,
  `mode-line-warning`, `mode-line-success`), the packages' (each recorded against the
  package whose `enable` defined it and removed when it is disabled), then the Lisp's
  (removed at `reload-init`). Defining a name again for the same owner MUST replace the
  earlier definition; a later definition of a name MUST win over an earlier one of
  another owner.
- **R37** A face MUST resolve against the current theme as follows: a syntax face starts
  from the theme's style for it (italic also when "italic of constructs" is on and it is
  `comment`, `docstring` or `keyword`); then, when it names another face to inherit
  from, the inherited face's resolved foreground, background, italic and bold fill what
  it does not set, followed to a depth of 16 and never to itself; then its own
  attributes override. A theme colour name the theme lacks MUST leave the attribute as
  inherited.
- **R38** A `Fixed` colour MUST be its light value on a light theme and its dark value on
  a dark one. A `Tint` MUST be the light or dark hue mixed into the theme's background in
  sixteenths, the largest proportion `t` in 16..1 for which the theme's foreground has a
  contrast of at least 4.6:1 on the mix; the background itself if none has.
- **R39** `face_table()` MUST be recomputed only when the theme (by identity), the italic
  of constructs, or any definition changed since it was last computed.
- **R40** `describe-face` with a string argument MUST show the face's page in `*Help*`
  (`Face: NAME`, its doc, `Defined by the package P.` for a package's, and `In the theme
  T: COLOURS.`), fail with `bad-input` "No face NAME" for an unknown one, and with no
  argument read a name in the minibuffer (category `face`, require-match).
- **R41** `list-faces-display` MUST write `*Faces*` (created read-only in `help-mode`
  when missing), one line per face in the order of `faces()` (a name defined twice listed
  once, at its first place, as drawn), each `NAME` padded to the longest name, two
  spaces, the sample `abcdefghijklm NOPQRSTUVWXYZ 0123` carrying `face` = NAME, two
  spaces and its colours; then switch to it.

### Characters

- **R42** `insert-char` MUST insert its character `N` times at point as one undo step of
  source `user`, `N` being the prefix argument (default 1, negative as 0). Its answer
  MUST be read as R60 says. An answer that is no character MUST fail
  with `bad-input` "Invalid character: ANSWER". Without an argument it MUST prompt
  (category `unicode-name`) with every named character except those whose name ends in
  `-` and their code in hex (`CJK UNIFIED IDEOGRAPH-4E00`), in code point order.

### Long lines

- **R43** In a window that does not wrap, a long line MUST be drawn through a window of
  its characters: from 256 characters before the first column in view to 256 after the
  last, one character a cell, control characters as spaces, in the text colour, without
  `face` colours, range faces, selection or tab and wide-character layout. Point's
  column, clicks and the cursor's rectangle on it MUST count one cell a character. The
  frame's scene MUST stay under 16 MiB for a 4 MiB line.
- **R44** `line_rows_shared(line, width)` of a long line MUST break it into rows once per
  `(rev, line, line_start, line_end, width)` and answer that same result until the key
  changes; the buffer keeps only the last such line. A line of 4,096 characters or fewer
  MUST be broken afresh each call. In `visual-line-mode` the engine MUST draw a long line
  a row at a time, only the rows in view, without its colours or selection.

### Invariants

- **R45** After every operation: `point <= len`, every mark `<= len`, and R17's span
  invariants. `check_invariants` MUST report the first violation.

### The control Lisp's positions and queries

- **R46** In the control Lisp every position taken or answered MUST be 1-based (decision
  0130): `point-min` is 1, `point-max` is `len + 1`, and the conversion to and from the
  protocol MUST be exactly `off(p) = p - 1`, `pos(o) = o + 1`. `goto-char` MUST clamp to
  `point-max` and fail with a contract error for a position that is not an exact positive
  integer. `delete-region`, `buffer-substring` and `get-text-property` MUST accept their
  two positions in either order and fail with "args out of range" for a position past
  `point-max`. `char-after` MUST answer `#f` at or past `point-max`; `char-before` `#f` at
  1 or past `point-max`. A node's offset in the tree (`set-buffer-position`,
  `buffer-position-at`) stays 0-based.
- **R47** `(get line-end POS)` MUST answer `line_end(line_of(POS))`; `(get line-number
  POS)` MUST answer `line_of(POS) + 1`; `(get count-lines START END)` (either order) MUST
  answer the number of line feeds in the range plus 1 when the range is non-empty and its
  last character is not a line feed.
- **R48** `(get forward-line POS N)` MUST answer `(TO SHORTAGE)` as Emacs's
  `forward-line`: for `N <= 0`, `TO` is the start of line `line_of(POS) + N` clamped at
  0 and `SHORTAGE` is `min(line_of(POS) + N, 0)`; for `N > 0` within the buffer, `TO` is
  the start of line `line_of(POS) + N` and `SHORTAGE` 0; beyond it, `TO = len` and
  `SHORTAGE` is the lines missing, less one when `TO != POS` and the text does not end in
  a line feed.
- **R49** The searches (`search`, `looking-at`, `looking-back`) MUST take an Emacs regexp
  (backreferences refused) with `^` and `$` at lines, fold case unless the buffer's
  `case-fold-search` is `#f`, and answer the match and groups as 0-based character
  offsets, `() ()` for a group that did not match, or nil. Forward: the first match
  starting at or after `FROM` and ending by `BOUND` (default `len`, raised to `FROM`).
  Backward: the match starting latest in `[BOUND, FROM]` (default 0, lowered to `FROM`)
  and ending by `FROM`. `looking-at`: a match starting at `POS`, the character before `POS`
  visible to `^` and `\b`. `looking-back`: the match ending at `POS` that starts latest at
  or after `LIMIT`. A regexp longer than 65,536 bytes, or one whose compiled program
  exceeds 2 MiB (lazy DFA cache 4 MiB), MUST be refused with `bad-input` without being
  built. A search running longer than 100 ms of the monotonic clock MUST stop with
  `search-too-long`. The last 32 compiled regexps (by text, folding and anchoring) MUST be
  reused.
- **R50** The runtime's overlays are ranges owned by `lisp-overlay`. `overlay-make ID
  START END` (offsets, either order) MUST remove the runtime's overlay `ID` if it exists
  and make it again in the command's buffer, faceless; `overlay-face ID FACE` MUST
  re-make it at its current place with FACE (a non-string removes the face);
  `overlay-after-string ID S` MUST set its `after` (a non-string clears it); both fail with
  `bad-input` "overlay ID is deleted" for an unknown ID. `overlay-delete ID` MUST remove
  it (an unknown ID is not an error). `(get overlay ID)` MUST answer `(START END)` when
  `ID` is an overlay of the query's buffer and nil otherwise. `reload-init` MUST remove
  every runtime overlay. Arguments that are not non-negative integers MUST fail with
  `bad-input` ("WHAT takes the runtime's overlay id first", "WHAT takes offsets").
- **R51** There is no narrowing. elisp-lite's `narrow-to-region` MUST signal
  `edom-unsupported` and `buffer-narrowed-p` MUST answer nil; `point-min` is always 1.
- **R52** `put-text-property` in the control Lisp MUST send one `set-prop` of the 0-based
  range in the command's batch (nothing for an empty range or a Lisp temp buffer); a
  symbol value MUST be sent as its name, except the six Emacs faces
  `font-lock-keyword-face`, `-string-`, `-comment-`, `-type-`, `-function-name-` and
  `-constant-face`, sent as `keyword`, `string`, `comment`, `type`, `function`,
  `constant`; nil and `#f` MUST be sent as nil (removal). Since R56, every Emacs face the
  core's syntax faces name is mapped.

### Settled since

- **R53** One threshold MUST decide what a long line is: the engine's `LONG_LINE` is
  `edom_core::wrap::LONG_ROWS` (4,096 characters), so the core keeps rows for exactly the
  lines the engine draws as long (R43, R44).
- **R54** `Buffer::set_point(pos)` MUST put point at `min(pos, length)` in every build, so
  R45 holds whoever holds a `&mut Buffer`.
- **R55** A face name refused by R35 MUST be said as `"NAME" is not a face's name (letters,
  digits, -, _, / and .)`.
- **R56** The control Lisp MUST send, besides R52's six, every Emacs face a syntax face's
  docstring names by the core's name: `font-lock-number-face` as `number`, `-operator-` as
  `operator`, `-punctuation-` as `punctuation`, `-builtin-` as `builtin`, `-preprocessor-` as
  `attribute`, `-escape-` as `escape`, `-doc-` as `docstring`, `-property-name-` as
  `property`; in `put-text-property`, `add-face-text-property` and `defface`'s `:inherit`.
- **R57** A `set-prop` of nil on a range none of whose characters carries the property MUST
  succeed and change nothing, in a read-only buffer too (R5; Emacs's
  `remove-text-properties` changes nothing there either). A removal of a property the range
  does carry is an edit, and R27 refuses it.
- **R58** A `read-only` span whose value is `#f` MUST guard nothing (`#f` is Emacs's nil; the
  Lisp sends it as nil, a native caller may set it).
- **R59** A face's tinted background MUST keep a contrast of at least 4.6:1 with the theme's
  foreground (decision 0149), and the test checks that value.
- **R60** `insert-char`'s answer MUST be read, as Emacs's `read-char-by-name` reads it, as
  a Unicode name in any case first, then bare hex, then Lisp's number syntax `#xH`, `#oO`,
  `#bB` and `#NNrD` (radix NN from 2 to 36; the letters in any case). edom also takes
  `U+H`/`u+H` and `#D` decimal, which Emacs does not (no name starts with `#` or `U+`, so the
  order between these and names does not matter).

### Hardening (2026-11-21)

Units, overflow and panics:

- **R61** Every position or count arriving from the wire MUST be converted with saturation
  (`wire_pos`: a `u64` past `usize::MAX` is `usize::MAX`) before it is validated; no
  conversion in this part MAY wrap or truncate. Positions answered on the wire are `i64`
  and MUST be the exact character offsets.
- **R62** `line_pos` and `char_pos` MUST NOT panic for any input: any `pos`, a `LinePos` with
  `line` or `character` equal to `u32::MAX`, an empty rope. A `character` that falls between
  the two UTF-16 code units of a character above U+FFFF MUST answer that character's position
  (rounded down), never the position after it.
- **R63** No operation of this part reachable from the wire, from a command or from a key
  MAY panic on any argument. Every raw edit MUST clamp its range as `mirror_replace` does
  (`start' = min(start, len)`, `end' = max(min(end, len), start')`); `splice_raw` with
  `start > end` or `end > len` MUST clamp, not panic (Divergence D12).
- **R64** `MarkId`s MUST NOT be reused within a buffer: the counter MUST NOT wrap
  (Divergence D13).
- **R65** A raw edit (`replace_all`, `replace_rope`, `splice_raw`, `mirror_replace`) MUST add
  exactly 1 to `rev` whether or not it changed the text; `set_prop_raw` adds 1 only when its
  clamped range is non-empty. This settles R6's "that changes it" for raw edits: a reader
  MUST treat a new `rev` as "may have changed", never as proof of a change.

Bounds:

- **R66** A text made by repeating a character a count of times (`insert-char`,
  `self-insert-command` and `newline` with a prefix argument, and any other command that
  repeats an insertion by its count) MUST be refused with `bad-input` `N characters are too
  many to insert` before anything is allocated when `count × len_utf8(c)` exceeds 64 MiB
  (67,108,864 bytes); a count of 0 or less inserts nothing and is not an error. These
  commands are in the edit-only set a guarded package and remote control may run
  (`core/src/principal.rs` `EDITS_ONLY`), so the count is untrusted (Divergence D10).
- **R67** One `insert` from the wire is bounded by the protocol's frame (16 MiB, UTF-8, the
  whole batch); a reply larger than the frame (`buffer-substring` of a large range) MUST be
  answered `too-large` (`the reply (N bytes) exceeds the maximum frame size`,
  `lisp-host/src/host.rs:968`) and MUST NOT close the connection. Native callers are not
  bounded by this part.
- **R68** The runtime's overlays (R50) MUST number at most 65,536 per editor; an
  `overlay-make` of a new ID past that MUST fail with `bad-input` `too many overlays (65536)`
  and change nothing. Re-making an existing ID is always allowed (Divergence D17).
- **R69** A buffer MUST carry at most 1,024 distinct text property names; a `set-prop` that
  would add the 1,025th MUST fail with `bad-input` `too many text properties (1024)` and the
  batch is refused. Every edit costs O(names) (`Props::insert_gap` visits each name), so the
  count is the bound on a keystroke's cost (Divergence D18).
- **R70** A buffer MUST hold at most `MARK_RING_MAX + 1` (17) Emacs marks: the mark dropped off
  the ring MUST be removed from the buffer's marks (`region.rs:115`), so the cost of an edit
  in marks (R45) does not grow with `C-SPC`s.
- **R71** The journal's limits, exactly: an edit MUST be appended while the journal holds
  fewer than 1,024 edits and the UTF-8 bytes of inserted text since the last take, this
  edit's included, are at most 1,048,576; otherwise the journal MUST be emptied and become
  full, without that edit. Its states are: none; edits (possibly zero); full. Transitions:
  `journal_start` none → edits (other states unchanged); an edit, edits → edits or full; a
  `replace_*`, edits or full → full; `journal_take`, edits or full → edits (empty), none →
  none; `journal_stop`, any → none; removing the buffer, any → gone.
- **R72** `line_rows`/`line_rows_shared` with `width` 0 MUST break as with width 1, never loop
  or panic; a character wider than `width` takes a row of its own.

Atomicity and ordering:

- **R73** A rolled-back batch MUST leave every range of the buffer where it was before the
  batch, as R14 requires of point and marks (Divergence D11). Its edits and their reversal
  are both journaled (R23), so a client following the journal ends at the buffer's text.
- **R74** All the pieces R29 deletes are changes of the one transaction of their batch: one
  undo step restores every piece, and a failure later in the batch restores them all.
- **R75** When R28 moves an insertion at point to a read-only span's end, rolling back the
  batch MUST put point back where it was before the batch (`point_before`), not at the span's
  end.
- **R76** The `ops` path MUST validate and apply one operation at a time in batch order; a
  failing operation's error is the batch's, and the operations before it are rolled back
  (R73, `spec/core/transactions.md`). No other thread reads or writes a buffer's text: every
  text operation and query runs on the editor's thread.

Errors and messages:

- **R77** R31's message MUST be `OP is not an operation on text`, `OP` the operation's wire
  name (`insert-node`, `remove-node`, ...), and MUST NOT include the operation's operands
  (Divergence D14).
- **R78** `add_range` on an id that is no buffer MUST NOT take a range id (R20's ids then stay
  consecutive for the ranges made) (Divergence D15).
- **R79** `overlay-face` and re-making an overlay to change its face MUST keep its `after`
  string (Emacs's `overlay-put` changes one property) (Divergence D16).

Time on the editor's thread (invariant 5):

- **R80** `point`, `point-max`, `rev`, `char-after`, `text-property`, `line-end`,
  `line-number`, `forward-line` and `count-lines` MUST be answered in O(log n) of the
  buffer's length (from the rope's line index), and `buffer-substring` in O(length of the
  range) (Divergence D19 for `count-lines`).
- **R81** A search (R49) MUST check its 100 ms deadline (monotonic clock) after each window
  forward and in `looking-at`, and after each match tried backward; one window's regex run
  (at most 4 MiB plus the 8 KiB margin) is not interrupted, so a search's time on the
  editor's thread is bounded by 100 ms plus one window's run.

Regressions (each a past bug):

- **R82** A forward search or `looking-at` over windows MUST answer the match a whole-text
  search answers whenever that match ends within 4 MiB of where the window began: a greedy
  match MUST NOT be cut short at a window's end (55c4fc13).
- **R83** A regexp in a buffer search MUST mean what it means to elisp-lite's `string-match`:
  one translator for both (2e42c47b).
- **R84** `looking-at` MUST see the character before `POS` (for `\b` and `^`), and
  `looking-back` MUST take the match that starts latest (ce904906).
- **R85** A wrapped long line MUST NOT be broken again for a frame when `rev`, the line, its
  ends and the width are unchanged (audit M10, 3bdeb08d; R44).
- **R86** A frame whose scene is too large for the GPU MUST NOT be drawn and MUST NOT panic;
  later frames try again (EN-0020, 69118e0a; `spec/engine/rendering.md`).
- **R87** Positions sent to a language server count UTF-16 code units, a character above
  U+FFFF as 2 (941ca193; R12, R13).
- **R88** A wire position of `u64::MAX` (or any past `usize::MAX`) MUST be `out-of-range`, not
  wrap to a small position (R3, R61).

Security:

- **R89** On a concealed buffer, a query MUST be refused (R33) unless it is one of: `point`,
  `point-max`, `rev`, `region`, `position`, `position-at`, `offset-of`, `focus`, `buffers`,
  `packages`, `setting`, `setting-type`, `major-mode`. A query added to the protocol is
  refused on a concealed buffer until it is listed here. The transaction
  summaries a hook is told (`TxnSummary`) carry no text; remote control's `buffer` method
  answers `text` null and `concealed` true (`core/src/remote_control.rs:2835`).
- **R90** A guarded package or a remote-control client reaches this part only through the
  protocol and the edit-only commands; whatever it sends is bounded by R3, R49, R61, R66 to
  R69, and it MUST NOT be able to stop the editor's thread for more than R81's bound, nor
  exhaust memory through a count (R66), overlays (R68) or property names (R69). Removing a
  `read-only` property is an ordinary `set-prop` it may make (R30): read-only text is not a
  boundary against it.
- **R91** A malicious file reaches this part only as text (`spec/core/files.md`): any
  sequence of characters, any line length and count. Nothing in it is interpreted here; a
  line of any length MUST be drawn within R43's scene bound, and U+0085, U+2028, U+2029 and
  lone CRs MUST NOT break lines (R9) so they cannot make the line numbers a language server
  or a picker sees differ from the buffer's.

### Hardening, second pass (2026-11-21)

- **R92** The list of queries answered on a concealed buffer is R89's and no other file's:
  `spec/security/principals.md` R28 (who is refused) and `spec/input/minibuffer.md` R86
  (where a secret must not reach: kill ring, history, undo, the session, logs) rely on it,
  and the log's copy of a secret is blanked by `spec/core/transactions.md` R70. A query that
  reads text through the tree rather than the buffer is refused by `spec/core/tree.md` R64.
- **R93** A buffer's text MUST change only through a transaction or through a raw edit
  (R7) made by the feature that draws that buffer itself (a listing, a log, a page's
  projection). A raw edit of a buffer with an undo history MUST forget it
  (`spec/core/transactions.md` R50); a rendered form made by a batch is held to
  `spec/core/tree.md` R67, so a Lisp batch never changes text outside the log.

## 5. State and persistence

In memory, per buffer: the rope; point (a `usize`); `rev` (`u64`); the property store
(name to span list, ordered by name); the marks (a list of `(MarkId, usize)`, empty for a
buffer shown in one window); the ranges (a list, in order added) and the optional journal;
`read_only` and `concealed` flags; `content_state` and `saved_state`; an optional syntax
tree and wrap cache; the last long line's rows. Per editor: the Emacs marks and rings by
buffer, the transient-mark flag, `this-command` and `last-command`; the face registry, its
generation and its cached table; the Lisp overlay table (runtime id to buffer and range
id); the regexp cache.

Nothing of this part is written to disk by this part. Text is saved by
`spec/core/files.md`; the session's record of buffers is `spec/core/session.md`. Ranges,
the journal, marks other than window points, faces and properties are never persisted
(Divergence D8 for properties across a save and revisit).

## 6. Errors

| Kind | Message | When |
|------|---------|------|
| `out-of-range` | `insert at P but point-max is N`, `delete S..E but point-max is N`, `set-point P but point-max is N`, `set-prop S..E but point-max is N`, `position P but point-max is N`, `range S..E but point-max is N` | R3 |
| `read-only` | `Buffer is read-only` | R27 |
| `read-only` | `Text is read-only` | R28, R29 |
| `bad-message` | `OP is not an operation on text` | R31 |
| `unknown-buffer` | `No buffer N` | R20 and the queries of an id that is no buffer |
| `effect-denied` | `this buffer holds a secret being typed: its text is the prompt's alone` | R33 |
| `bad-input` | `The mark is not set now, so there is no region` | R15 (`region_bounds`, region commands) |
| `bad-input` | `No mark set in this buffer` | R15 |
| `bad-input` | `Invalid regexp: longer than 65536 bytes`, `Invalid regexp: "R" is too large to search with`, `Invalid regexp: "R"`, or the translator's message | R49 |
| `search-too-long` | `the search took longer than 100 ms and was stopped` | R49 |
| `bad-input` | `overlay ID is deleted`, `WHAT takes the runtime's overlay id first`, `WHAT takes offsets` | R50 |
| `bad-input` | `"NAME" is not a face's name (letters, digits, -, _, / and .)` | R35, R55 |
| `bad-input` | `NAME: foreground V is neither #rrggbb nor a theme's colour` (and `background`), `NAME: foreground takes one colour, or one for light and one for dark` | `FaceSpec::from_lisp` |
| `bad-input` | `No face NAME`, `describe-face takes a face's name, not V` | R40 |
| `bad-input` | `Invalid character: ANSWER`, `insert-char takes a name, not V` | R42 |
| Racket contract error | `args out of range` with position, point-min and point-max; `a position (an exact positive integer, 1 the buffer's start)` | R46 |
| `edom-unsupported` (elisp-lite signal) | data `(narrow-to-region "narrowing (C-22 round 2)")` | R51 |
| `bad-input` | `N characters are too many to insert` | R66 (not yet in the code) |
| `too-large` | `the reply (N bytes) exceeds the maximum frame size` | R67 |
| `bad-input` | `too many overlays (65536)` | R68 (not yet in the code) |
| `bad-input` | `too many text properties (1024)` | R69 (not yet in the code) |

## 7. Security

- Edits through this part act as whoever made the transaction (`spec/core/transactions.md`
  for sources and principals); this part checks no grants itself.
- Untrusted input reaching it: text and positions from the Lisp runtime and packages (any
  `u64` position, bounded by R3), regexps from the Lisp (bounded by R49's size, program
  and time limits: SEC-0098), property values (any `Value`, unbounded in size here; the
  frame limit of the protocol bounds one batch), face definitions (names restricted by
  R35).
- A secret being typed is refused to readers by R33 (SEC-0093), its line structure too.
- Read-only text (R28) protects an export's prefixes from edits, not from a package that
  removes the property first (R30); it is not a security boundary.
- By attacker (`docs/threat-model.md`): a malicious file or repository gives text only
  (R91); a guarded package and a remote-control client are bounded by R90 (counts, overlays,
  property names, regexps, time); another local process of the same user is out of scope and
  nothing of this part is on disk for it to change. Known gaps: face definitions from the
  Lisp are unbounded in number and name length and may restyle the core's faces (R36), so a
  guarded package can make text unreadable (foreground on its background); not a boundary
  either.

## 8. Performance

| Bound | Measured by |
|-------|-------------|
| Positions, lines and UTF-16 conversions are O(log n) in the rope (ropey). | Unmeasured here. |
| An edit costs O(total spans of all names after the edit) for properties, O(marks) and O(ranges); a buffer shown in one window has no marks. | Unmeasured. |
| A journal holds at most 1,024 edits or 1 MiB of inserted text (R24). | `packages/lsp/tests/lsp.rs` (behaviour only). |
| A Lisp search takes at most 100 ms of the editor thread (R49) and copies windows of 16 KiB, doubling to 4 MiB, sliding past that (8 KiB margin); backward windows start at 256 bytes. | `core/src/lisp_text.rs::tests::measure_search_loop` (ignored; a measurement), docs/design/measurements.md 2026-11-20 round 2. |
| A frame of a window on a 4 MiB line draws a scene under 16 MiB (R43). | `engine/tests/long_line.rs::a_window_on_one_four_megabyte_line_draws_it`. |
| A wrapped 4 MiB line is broken into rows once per revision and width (R44); typing in it breaks the whole line again at each keystroke. | `engine/tests/long_line.rs::a_wrapped_window_on_one_four_megabyte_line_draws_the_rows_in_view` (time printed, not asserted). |
| The face table is resolved once per theme, italic setting and definition generation (R39). | Unmeasured. |
| Text queries O(log n), `buffer-substring` O(range) (R80); `count-lines` is O(range) today (D19). | Unmeasured. |
| A search's editor-thread time is at most 100 ms plus one window's regex run (R81). | Unmeasured (the budget itself is untested, R49). |
| An edit's cost in properties is O(names), names at most 1,024 (R69); in Emacs marks at most 17 (R70). | Unmeasured. |

## 9. Conformance

| Rule | Test |
|------|------|
| R1 | `core/src/buffer.rs::tests::positions_count_scalar_values` |
| R2, R3 | `core/src/buffer.rs::tests::positions_count_scalar_values`, `core/src/buffer.rs::tests::huge_wire_positions_are_out_of_range`, `core/tests/properties.rs::batches_match_the_model_and_are_atomic` |
| R4 | `core/src/buffer.rs::tests::positions_count_scalar_values`; the wire's nil answer unchecked |
| R5 | `core/src/buffer.rs::tests::no_op_edits_record_nothing`, `core/tests/documents.rs::a_read_only_buffer_refuses_edits_and_lets_point_move` (point-only) |
| R6 | `core/tests/properties.rs::batches_match_the_model_and_are_atomic` (batches); raw edits' bumps unchecked |
| R7 | unchecked (no test of `replace_all` dropping ranges and properties, nor of `splice_raw`'s point) |
| R7a | `core/tests/auto_revert.rs::an_auto_revert_keeps_diagnostics_and_overlays` |
| R8 | `core/tests/properties.rs::an_unmodified_buffer_equals_its_file` |
| R9, R10, R11 | `core/src/buffer.rs::tests::lines_break_at_lf_only` |
| R12, R13 | `core/src/ranges.rs::tests::line_positions_count_utf16_units`, `core/src/ranges.rs::tests::positions_are_utf16_columns_and_go_back_to_the_same_character`, edom-lsp's positions_with_astral_characters_are_counted_in_utf16_units; saturation unchecked |
| R14 | `core/src/buffer.rs::tests::point_is_an_advancing_marker`, `core/tests/windows.rs::two_windows_on_one_buffer_have_their_own_points`, `core/tests/windows.rs::a_failed_batch_leaves_the_other_windows_points_alone`, `core/tests/windows.rs::undo_moves_the_selected_windows_point_and_keeps_the_others_valid` |
| R15 | `core/tests/emacs_keys.rs::the_region_is_between_point_and_the_mark`, `core/tests/emacs_keys.rs::exchange_mark_whole_buffer_and_mark_word`, `core/tests/emacs_keys.rs::the_mark_ring_goes_back_through_earlier_marks`; the ring's limit of 16 and forgetting a removed buffer's marks unchecked |
| R16 | `core/tests/emacs_keys.rs::the_region_is_between_point_and_the_mark`, `core/tests/emacs_keys.rs::transient_mark_mode_off_leaves_the_region_undrawn` |
| R17 | `core/src/props.rs::tests::set_overwrites_splits_and_merges`, `core/src/props.rs::tests::nil_removes_and_empty_names_disappear`, `core/src/props.rs::tests::lookup_by_position`, `core/tests/properties.rs::batches_match_the_model_and_are_atomic` |
| R18 | `core/src/props.rs::tests::insertion_shifts_grows_or_splits`, `core/src/buffer.rs::tests::typing_inside_a_span_extends_it_and_at_its_edges_does_not`, `core/src/props.rs::tests::deletion_then_split_insert_and_put_is_the_identity`, `core/tests/properties.rs::undo_everything_then_redo_everything` |
| R19 | `core/src/props.rs::tests::deletion_clips_shifts_and_merges`, `core/src/props.rs::tests::restore_undoes_set`, `core/tests/editor.rs::undo_restores_text_properties`, `core/src/buffer.rs::tests::rollback_restores_text_point_and_props` |
| R20, R21, R22 | `core/tests/ranges.rs::ranges_follow_insertions_and_deletions_and_undo`; id order and `set_range_after`'s answer unchecked |
| R23 | edom-lsp's a_file_is_opened_synced_and_diagnosed_and_the_server_answers_requests, edom-lsp's positions_with_astral_characters_are_counted_in_utf16_units |
| R24, R25 | unchecked (no test reaches the limits or takes `Full`) |
| R26, R27 | `core/tests/documents.rs::a_read_only_buffer_refuses_edits_and_lets_point_move` |
| R28, R29, R30 | edom-wgrep's prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says (through evil keys); the error case of R28 and R29's empty result unchecked |
| R31 | unchecked |
| R32 | unchecked here (engine) |
| R33 | `core/tests/principals.rs::a_secret_being_typed_is_read_by_nobody` (`buffer-substring`, `char-after`, `text`, `forward-line`, `line-end`, `line-number`, `count-lines`, `overlay`); the other queries unchecked |
| R34 | `engine/src/leaf.rs::tests::the_face_property_shows_over_the_syntax_colours`; range underlines and `after` strings unchecked here |
| R35 | unchecked |
| R36 | `core/tests/faces_and_chars.rs::list_faces_display_draws_a_sample_in_each_face`, `tests/integration/tests/lisp_library.rs::defface_defines_a_face_drawn_in_the_themes_colours`; package removal unchecked here (`packages/agda/tests/faces.rs` covers Agda's faces) |
| R37 | `core/src/faces.rs::tests::inheritance_takes_what_a_face_does_not_set`; italic of constructs unchecked here |
| R38 | `core/src/faces.rs::tests::colours_are_the_themes_and_tints_keep_text_readable` (asserts 4.5:1, not 4.6:1) |
| R39 | unchecked |
| R40 | `core/tests/faces_and_chars.rs::describe_face_reads_a_face_and_says_how_the_theme_draws_it` |
| R41 | `core/tests/faces_and_chars.rs::list_faces_display_draws_a_sample_in_each_face` |
| R42 | `core/src/unicode.rs::tests::characters_are_read_by_name_or_code_as_emacs_reads_them`, `core/tests/faces_and_chars.rs::insert_char_reads_a_unicode_name_or_a_code_and_takes_a_count` |
| R43 | `engine/tests/long_line.rs::a_window_on_one_four_megabyte_line_draws_it` (skipped without a GPU) |
| R44 | `engine/tests/long_line.rs::a_wrapped_window_on_one_four_megabyte_line_draws_the_rows_in_view` (skipped without a GPU); the cache key unchecked |
| R45 | `core/tests/properties.rs::batches_match_the_model_and_are_atomic` (calls `check_invariants`) |
| R46 | `lisp/control/tests/control-test.rkt` test-case "point, goto-char, insert, delete-region, buffer-substring, char-after: 1-based (decision 0130)" |
| R47, R48 | `core/src/lisp_text.rs::tests::forward_line_counts_as_emacs_does`, `lisp/control/tests/control-test.rkt` test-case "lines as Emacs counts them", `tests/integration/tests/lisp_library.rs::searches_lines_properties_overlays_and_timers` |
| R49 | `core/src/lisp_text.rs::tests::a_regexp_too_long_or_too_large_is_refused_not_built`, `::searches_over_windows_agree_with_searches_over_the_whole_text`, `::a_long_search_finds_what_lies_past_many_windows`, `::a_match_longer_than_the_first_window_is_found_whole`, `::looking_at_sees_the_character_before_point`, `::looking_back_takes_the_match_that_starts_latest`, `::compiled_regexps_are_kept_and_the_oldest_dropped`, `tests/integration/tests/lisp_round_trips.rs::overlays_on_matches_and_string_matches_ask_little` (case folding); the 100 ms budget unchecked |
| R50 | `tests/integration/tests/lisp_library.rs::searches_lines_properties_overlays_and_timers`; the errors and `reload-init` removal unchecked |
| R51 | `lisp/elisp-lite/tests/honesty-test.rkt` test-case "an unsupported function is unbound and its void-function message says why" |
| R52 | `tests/integration/tests/lisp_library.rs::searches_lines_properties_overlays_and_timers` (`font-lock-keyword-face` sent as `keyword`) |
| R54 | `core/src/buffer.rs::tests::set_point_past_the_end_is_the_end` |
| R56 | `lisp/control/tests/control-test.rkt` test-case "every font-lock face the core draws is sent by the core's name" |
| R57 | `core/tests/properties.rs::removing_a_property_nothing_carries_is_not_refused_in_a_read_only_buffer` |
| R58 | `core/tests/properties.rs::a_read_only_property_of_false_guards_nothing` |
| R59 | `core/src/faces.rs::tests::colours_are_the_themes_and_tints_keep_text_readable` |
| R60 | `core/src/unicode.rs::tests::characters_are_read_by_name_or_code_as_emacs_reads_them` |

| R61, R88 | `core/src/buffer.rs::tests::huge_wire_positions_are_out_of_range` |
| R62 | `core/src/ranges.rs::tests::positions_are_utf16_columns_and_go_back_to_the_same_character` (round trip only); `u32::MAX` fields and the middle of a surrogate pair unchecked |
| R70 | `core/tests/emacs_keys.rs::the_mark_ring_keeps_sixteen_earlier_marks` (the ring's length; removal of the dropped mark from the buffer unchecked) |
| R63 | `core/src/buffer.rs::tests::a_raw_splice_clamps_its_range` (`splice_raw`; the other raw edits clamp already) |
| R64 | `core/src/buffer.rs::tests::mark_ids_are_not_reused_past_32_bits` |
| R66 | `core/tests/editor.rs::a_count_too_large_to_insert_is_refused_before_anything_is_made` (`self-insert-command`, `newline`, `just-one-space`, `open-line`; `insert-char` shares the check, unchecked) |
| R68 | `core/tests/ranges.rs::the_runtime_makes_at_most_65536_overlays` |
| R69 | `core/src/buffer.rs::tests::a_buffer_carries_at_most_1024_property_names` |
| R73 | `core/tests/ranges.rs::a_rolled_back_batch_leaves_every_range_where_it_was` (the journal's part unchecked) |
| R77 | `core/src/buffer.rs::tests::a_tree_operation_on_text_is_named_without_its_operands` |
| R78 | `core/tests/ranges.rs::a_range_for_no_buffer_takes_no_id` |
| R79 | `core/tests/ranges.rs::setting_an_overlays_face_keeps_its_after_string_and_its_place` |
| R80 | `core/tests/ranges.rs::count_lines_answers_from_the_line_index_as_emacs_counts` (the answers; the time is by construction, `char_to_line`) |
| R82 | `core/src/lisp_text.rs::tests::a_match_longer_than_the_first_window_is_found_whole`, `::searches_over_windows_agree_with_searches_over_the_whole_text` |
| R83 | `core/src/lisp_text.rs::tests::a_regexp_means_in_a_core_buffer_what_it_means_in_a_string` |
| R84 | `core/src/lisp_text.rs::tests::looking_at_sees_the_character_before_point`, `::looking_back_takes_the_match_that_starts_latest` |
| R85 | `engine/tests/long_line.rs::a_wrapped_window_on_one_four_megabyte_line_draws_the_rows_in_view` (time printed, not asserted) |
| R87 | edom-lsp's positions_with_astral_characters_are_counted_in_utf16_units |
| R89 | `core/tests/principals.rs::a_secret_being_typed_is_read_by_nobody`, `core/tests/principals.rs::only_the_listed_queries_are_answered_on_a_secret` (remote control's `text` null unchecked) |
| R92 | `core/tests/principals.rs::only_the_listed_queries_are_answered_on_a_secret` (the list; the citations are prose) |
| R93 | Untested (fails today: `spec/core/transactions.md` D18, `spec/core/tree.md` D7). |

Untested new rules: R65, R67, R71, R72, R74, R75, R76, R81, R86, R90, R91 (11 of 31); second pass: R93.

### Tests to tag

These check a rule but carry no `// spec: core/text#Rn` comment:

- `core/src/buffer.rs::tests`: `positions_count_scalar_values` (R1 to R4),
  `huge_wire_positions_are_out_of_range` (R3, R61, R88), `no_op_edits_record_nothing` (R5),
  `lines_break_at_lf_only` (R9 to R11), `point_is_an_advancing_marker` (R14),
  `typing_inside_a_span_extends_it_and_at_its_edges_does_not` (R18),
  `rollback_restores_text_point_and_props` (R19).
- `core/src/props.rs::tests`: `set_overwrites_splits_and_merges`,
  `nil_removes_and_empty_names_disappear`, `lookup_by_position`, `empty_ranges_are_ignored`
  (R17, R5), `insertion_shifts_grows_or_splits`,
  `deletion_then_split_insert_and_put_is_the_identity` (R18),
  `deletion_clips_shifts_and_merges`, `restore_undoes_set` (R19).
- `core/src/ranges.rs::tests`: `line_positions_count_utf16_units`,
  `positions_are_utf16_columns_and_go_back_to_the_same_character` (R12, R13, R62).
- `core/src/lisp_text.rs::tests`: `forward_line_counts_as_emacs_does` (R48),
  `a_regexp_too_long_or_too_large_is_refused_not_built`,
  `searches_over_windows_agree_with_searches_over_the_whole_text`,
  `a_long_search_finds_what_lies_past_many_windows`,
  `a_match_longer_than_the_first_window_is_found_whole`,
  `looking_at_sees_the_character_before_point`, `looking_back_takes_the_match_that_starts_latest`,
  `compiled_regexps_are_kept_and_the_oldest_dropped`,
  `a_regexp_means_in_a_core_buffer_what_it_means_in_a_string` (R49, R82 to R84).
- `core/src/faces.rs::tests::inheritance_takes_what_a_face_does_not_set` (R37);
  `engine/src/leaf.rs::tests::the_face_property_shows_over_the_syntax_colours` (R34).
- `core/tests/properties.rs`: `batches_match_the_model_and_are_atomic` (R2, R3, R6, R17,
  R45), `an_unmodified_buffer_equals_its_file` (R8), `undo_everything_then_redo_everything`
  (R18).
- `core/tests/windows.rs`: `two_windows_on_one_buffer_have_their_own_points`,
  `a_failed_batch_leaves_the_other_windows_points_alone`,
  `undo_moves_the_selected_windows_point_and_keeps_the_others_valid` (R14).
- `core/tests/emacs_keys.rs`: `the_region_is_between_point_and_the_mark`,
  `exchange_mark_whole_buffer_and_mark_word`, `the_mark_ring_goes_back_through_earlier_marks`
  (R15), `transient_mark_mode_off_leaves_the_region_undrawn` (R16),
  `the_mark_ring_keeps_sixteen_earlier_marks` (R15, R70; tagged for input/emacs-editing only).
- `core/tests/editor.rs::undo_restores_text_properties` (R19);
  `core/tests/ranges.rs::ranges_follow_insertions_and_deletions_and_undo` (R20 to R22);
  `core/tests/documents.rs::a_read_only_buffer_refuses_edits_and_lets_point_move` (R5, R26,
  R27).
- `core/tests/faces_and_chars.rs`: `list_faces_display_draws_a_sample_in_each_face` (R36,
  R41), `describe_face_reads_a_face_and_says_how_the_theme_draws_it` (R40),
  `insert_char_reads_a_unicode_name_or_a_code_and_takes_a_count` (R42).
- `engine/tests/long_line.rs`: `a_window_on_one_four_megabyte_line_draws_it` (R43),
  `a_wrapped_window_on_one_four_megabyte_line_draws_the_rows_in_view` (R44, R85).
- edom-lsp's tests/lsp.rs: edom-lsp's a_file_is_opened_synced_and_diagnosed_and_the_server_answers_requests
  (R23), edom-lsp's positions_with_astral_characters_are_counted_in_utf16_units (R12, R13, R23, R87).
- edom-wgrep's prefixes_cannot_be_edited_and_emptying_or_deleting_a_line_does_what_it_says
  (R28 to R30).
- `tests/integration/tests/lisp_library.rs`: `searches_lines_properties_overlays_and_timers`
  (R47, R48, R50, R52), `defface_defines_a_face_drawn_in_the_themes_colours` (R36);
  `tests/integration/tests/lisp_round_trips.rs::overlays_on_matches_and_string_matches_ask_little`
  (R49).
- `lisp/control/tests/control-test.rkt`:
  "point, goto-char, insert, delete-region, buffer-substring, char-after: 1-based (decision 0130)"
  (R46), "lines as Emacs counts them" (R47, R48);
  `lisp/elisp-lite/tests/honesty-test.rkt`
  "an unsupported function is unbound and its void-function message says why" (R51).

Rules no test checks yet: R7, R24, R25, R31, R32, R35, R39, R53 (one constant is the other),
R55; and the parts named
"unchecked" above of R4, R6, R12, R15, R20 to R22, R28 to R29, R33, R34, R36, R37, R44,
R49 (the time budget), R50.

## 10. Divergences

- **D3** Resolved: `docs/reference/protocol.md` says the `region` query answers the active Emacs region as well as evil's visual selection (decision 0141).
- **D7** Resolved: R33 refuses the line queries and `overlay` on a concealed buffer.
- **D8** Resolved (leftovers, the owner's decision): a revert keeps diagnostics and the
  Lisp's overlays (R7a; `core/tests/auto_revert.rs::an_auto_revert_keeps_diagnostics_and_overlays`).
  A save and revisit still starts with none: properties and ranges are not saved.
- **D9** The forward search over windows (decision 0155) documents that "a match that
  began earlier and runs past both windows can be missed": Emacs's `re-search-forward`
  never misses one. The tests check agreement with a whole-text search on generated texts
  only.
- **D10** Resolved: `crate::unicode::repeated` refuses a count past 64 MiB before anything is
  made (`insert-char`, `self-insert-command`, `newline`, `just-one-space`, `open-line`);
  evil's visual paste and right shift are cut or refused by the same bound.
- **D11** Resolved: `Recorder` keeps the ranges' positions and a rollback puts them back.
- **D12** Resolved: `splice_raw` clamps its range as `mirror_replace` does.
- **D13** Resolved: `MarkId` is `u64`.
- **D14** Resolved: the message names the operation by `Op::wire_name`.
- **D15** Resolved: `add_range` looks the buffer up before it takes an id.
- **D16** Resolved: `overlay-face` sets the face in place (`Editor::set_range_face`), and
  `overlay-make` of an existing ID keeps its face and `after` string.
- **D17** Resolved: `overlay-make` refuses a new ID past 65,536 (`OVERLAYS_MAX`).
- **D18** Resolved: `Recorder::set_prop` refuses a 1,025th name (`PROP_NAMES_MAX`).
- **D19** Resolved: `count-lines` subtracts the rope's line numbers.
- **D20** Resolved (security round 2): `refuse_secret_query` answers on a concealed buffer
  only the queries R89 lists (an allow-list, `core/src/editor.rs`).
- **Third pass (2026-11-22).** D10 to D20 checked against the code: `repeated`
  (`core/src/unicode.rs:93`), `OVERLAYS_MAX` (`core/src/lisp_text.rs:29`, checked at `:533`),
  `PROP_NAMES_MAX` (`core/src/props.rs:95`, `:105`), `set_range_face`
  (`core/src/ranges.rs:286`), `splice_raw`'s clamp (`core/src/buffer.rs:599`) and
  `refuse_secret_query` (`core/src/editor.rs:3276`) are there. No new divergence was found
  here; text is kept as read (no Unicode normalization), so a search for an NFC name does
  not find the NFD form a directory listing of an HFS+ volume shows, as in Emacs, which is
  not counted as a divergence.

### Ninth pass (2026-11-24)

- **R33: the test does not cross the boundary.** Its test
  (`core/tests/principals.rs::a_secret_being_typed_is_read_by_nobody`) asks the core's
  query function with the caller named; no test sends `buffer-substring` or `char-after`
  on a concealed buffer from the Lisp host, or from the sandbox runtime with no invoke
  (spec/security/principals.md D23's path). R33 refuses every caller, so the host's choice
  of principal does not change the answer here; the gap is in what the test shows, not
  known in the code. Found by reading.

