# Syntax highlighting and the file's mode

Written from the code as of 2026-11-21 (`syntax/`, `core/src/syntax.rs`,
`core/src/major_mode.rs`, `core/src/buffer.rs`, `engine/src/leaf.rs`, `engine/src/engine.rs`).
Reasons are in `docs/design/decisions/syntax.md` (SYN-0001 to SYN-0007; the `lamd` language
of SYN-0010 and R58's lazy modes of SYN-0011 were added on 2026-12-10, the `antt` language
of SYN-0012 on 2026-12-18), decisions 0061 and
0117.

## 1. Scope

This part is responsible for:

- the languages edom highlights, their grammars and highlight queries;
- choosing a language from a file's name (`Language::for_path`);
- keeping each buffer's tree-sitter tree in step with its text, and reparsing it within a
  budget on the editor's thread or on a thread of its own;
- turning a query's captures into faces on the lines a frame shows;
- breadcrumbs (the named definitions around a place), as data;
- choosing the major mode of a buffer that visits a file (`auto-mode-alist`, then edom's
  own mapping), and the language that mode gives the buffer.

It is not responsible for: what colour a face is drawn in (`spec/engine/faces-themes.md`);
how a coloured line is shaped, cached and drawn, or where the breadcrumbs appear in the mode
line (`spec/engine/rendering.md`, `spec/engine/faces-themes.md`); what a major mode is
beyond choosing one for a file (its layers, hooks, bodies, `define-derived-mode`: the
major-mode specification of the core); indentation and comment syntax, which read the
buffer's language but are specified with editing.

## 2. Terms

- **Language**: one of the values of `edom_syntax::Language` (R1).
- **Tree**: a buffer's tree-sitter syntax tree. It may be **stale**: behind the text.
- **Generation**: a `u64` kept per buffer's syntax, bumped whenever the tree or the text it
  follows changes (R9, R10, R12, R16). Equal generations mean equal highlights.
- **Budget**: the time a reparse may take on the editor's thread, by the editor's monotonic
  clock (`std::time::Instant`).
- **Job**: a parse running on a thread of its own for one buffer.
- **Slow**: a buffer's flag saying its last reparse took more than half its budget (R13).
- **Span**: `edom_syntax::Span { start, end, face }`: a run of one face on one line, `start`
  and `end` in bytes (UTF-8) of the line, end exclusive.
- **Line**: a line of the buffer's rope; ropey is built without `unicode_lines` and
  `cr_lines`, so only `\n` ends a line. Line numbers in this file are 0-based line indices.
- **Shown buffer**: a buffer displayed in a window of the current workspace.
- **Built-in mode of a language**: the major mode R33's table gives it.

## 3. Interface

### Rust items (`edom_syntax`, re-exported as `edom_core::edom_syntax` and
`edom_api::syntax`)

| Item | Contract |
|---|---|
| `Language` (enum), `Language::ALL: [Language; 26]`, `name()`, `from_name(&str)`, `for_path(&Path)`, `Display` | R1, R2 |
| `Face` (enum), `Face::ALL: [Face; 20]`, `index()`, `name()` | R5 |
| `face_for_capture(&str) -> Option<Face>` | R6 |
| `Span` | §2, R24 |
| `Syntax::new(Language)` | an unparsed, stale syntax, generation 0, not slow |
| `Syntax::language`, `is_stale`, `is_parsing`, `is_slow`, `generation`, `tree` | read the state of §2 |
| `Syntax::inserted(&Rope, pos, chars)`, `Syntax::will_delete(&Rope, start, end)` | R9 |
| `Syntax::reset()` | R10 |
| `Syntax::update(&Rope, Duration, Option<&Waker>) -> Update` | R12 to R15 |
| `Update::{Current, Parsed, Background}` | R12 |
| `Waker = Arc<dyn Fn() + Send + Sync>` | called from a parse thread when a tree is ready (R15) |
| `Syntax::poll() -> bool` | R16 |
| `Syntax::finish_now(&Rope)` | R18 |
| `Syntax::highlight_lines(&Rope, Range<usize>) -> Vec<Vec<Span>>` | R24 to R28 |
| `Syntax::crumbs(&Rope, pos) -> Vec<String>`, `Syntax::crumb_starts(&Rope, pos) -> Vec<usize>`, `crumbs::CRUMB_MAX = 40`, `crumbs::has_crumbs(Language)` | R30, R31 |
| `impl Clone for Syntax` | R19 |

### Rust items (`edom_core`, and `edom_api` where noted)

| Item | Contract |
|---|---|
| `SYNTAX_BUDGET: Duration` = 2 ms | R20 |
| `Editor::buffer_language(BufferId) -> Option<Language>` | the language buffer `id` is highlighted as; `None` for none or no such buffer |
| `Editor::set_buffer_language(BufferId, Option<Language>) -> Result<(), WireError>` (also `edom_api`) | R8, R40 |
| `Editor::update_syntax(Duration) -> bool` | R21 |
| `Editor::poll_background()` | among its work, R22 |
| `Editor::finish_syntax()` | R18, for every buffer |
| `major_mode::mode_of_language(Language) -> &'static str` | R33 |
| `major_mode::AUTO_MODE_ALIST = "auto-mode-alist"` | R37 |

### Settings

| Name | Type | Default | Who may set it |
|---|---|---|---|
| `auto-mode-alist` | list of pairs, each a list of two strings `(REGEXP MODE)`; the Lisp writes a pair as `("\\.foo\\'" . foo-mode)` | `()` | any principal allowed to set core settings (init files, packages through `use-package`'s `#:mode`, `setopt`, `add-to-list`) |

### Hooks

| Name | When | Arguments | Current buffer |
|---|---|---|---|
| `auto-mode-hook` | right after R32 gave a buffer its mode for a path (R32) | the buffer (integer id), the path (string, lossy UTF-8) | unchanged |
| `NAME-hook`, `after-change-major-mode-hook` | when R32 gives a mode; specified with major modes | the buffer | |

### Commands

None. A major mode's command (`rust-mode`, ...) is specified with major modes; it gives the
buffer the mode's language as R34 says.

## 4. Behaviour

### Languages, grammars and queries

**R1.** The languages are exactly these 26, in this order (`Language::ALL`), with these names
(`Language::name`): `rust`, `nix`, `agda`, `lean`, `typst`, `latex`, `elisp`, `markdown`,
`racket`, `scheme`, `toml`, `json`, `bash`, `python`, `yaml`, `javascript`, `typescript`,
`tsx`, `go`, `c`, `cpp`, `html`, `css`, `lua`, `lamd`, `antt`. `Language::from_name(l.name())` MUST be
`Some(l)` for each, and `from_name` of any other string MUST be `None` (exact, case-sensitive
comparison).

**R2.** `Language::for_path(path)` MUST return, in this order of precedence:

1. `None` if the path has no final component or it is not valid UTF-8;
2. by the whole final component (case-sensitive): `Cargo.lock`, `uv.lock`, `poetry.lock`
   → `toml`; `flake.lock`, `.jjconfig` → `json`; `.bashrc`, `.bash_profile`, `.profile`,
   `.zshrc`, `.zprofile`, `.zshenv`, `.envrc`, `PKGBUILD` → `bash`; `.emacs`, `Cask` →
   `elisp`;
3. by the extension (Rust's `Path::extension`: the text after the last `.` of the final
   component, none for a component that starts with its only `.`), case-sensitive:

   | Extensions | Language |
   |---|---|
   | `rs` | rust |
   | `nix` | nix |
   | `agda` | agda |
   | `lean` | lean |
   | `typ`, `hel`, `fx` | typst |
   | `tex`, `sty`, `cls`, `ltx`, `dtx` | latex |
   | `el` | elisp |
   | `md`, `markdown` | markdown |
   | `rkt`, `rktl`, `rktd` | racket |
   | `scm`, `ss`, `sld`, `sls` | scheme |
   | `toml` | toml |
   | `json`, `jsonc` | json |
   | `sh`, `bash`, `zsh` | bash |
   | `py`, `pyi` | python |
   | `yml`, `yaml` | yaml |
   | `js`, `mjs`, `cjs`, `jsx` | javascript |
   | `ts`, `mts`, `cts` | typescript |
   | `tsx` | tsx |
   | `go` | go |
   | `c`, `h` | c |
   | `cc`, `cpp`, `cxx`, `c++`, `hh`, `hpp`, `hxx`, `h++`, `inl` | cpp |
   | `html`, `htm` | html |
   | `css` | css |
   | `lua` | lua |
   | `lamd` | lamd |
   | `antt` | antt |

4. otherwise `None`.

**R3.** Every grammar MUST be compiled into edom from a crate listed in `syntax/Cargo.toml`
(from crates.io, except `lamd`'s and `antt`'s, from the edom-editor organisation's git at a
pinned commit: SYN-0010, SYN-0012);
edom MUST NOT load a grammar at run time (SYN-0007). Every grammar and query MUST be MIT,
Apache-2.0 or 0BSD; no helix (MPL-2.0) query is used.

**R4.** Each language's highlight query is fixed at build time: the grammar crate's own
query, except `lean`, `typst` and `latex`, whose query is edom's (`syntax/queries/*.scm`);
`markdown` uses the crate's block query, then `syntax/queries/markdown.scm` (a fenced
block's content is `raw`), and R59's second grammar for the text in its blocks. Where a
query builds on another, the parts are joined with `"\n"` in this order: `javascript` = JavaScript's highlights, then its JSX
highlights; `typescript` = JavaScript's, then TypeScript's; `tsx` = JavaScript's,
JavaScript's JSX, then TypeScript's; `go` = the crate's, then `syntax/queries/go.scm`; `cpp`
= C's, then C++'s. Every language's query MUST compile against its grammar.

### Faces

**R5.** The faces are exactly these 20, with these names (`Face::name`): `keyword`,
`string`, `comment`, `type`, `function`, `constant`, `number`, `operator`, `punctuation`,
`variable.builtin`, `attribute`, `heading`, `builtin`, `escape`, `link`, `raw`, `emphasis`,
`strong`, `docstring`, `property`. Plain text has no face (the default face).

**R6.** `face_for_capture(name)` MUST look `name` up in the table below; if it is absent,
remove the last `.`-separated component and look again; if no `.` is left, return `None`.
A name found in the "default" row returns `None` at once (it stops the search).

| Capture names (exact) | Face |
|---|---|
| `keyword`, `conditional`, `repeat`, `include`, `exception`, `storageclass`, `tag`, `markup.list` | keyword |
| `string`, `character` | string |
| `comment` | comment |
| `comment.documentation`, `string.documentation` | docstring |
| `type`, `constructor`, `module`, `namespace`, `type.builtin` | type |
| `function`, `method`, `function.method` | function |
| `function.builtin`, `function.macro`, `macro` | builtin |
| `constant`, `boolean`, `string.special.symbol`, `string.special`, `symbol`, `label` | constant |
| `escape`, `string.escape`, `constant.character.escape` | escape |
| `number`, `float`, `constant.numeric`, `number.float` | number |
| `operator`, `keyword.operator` | operator |
| `punctuation` | punctuation |
| `variable.builtin`, `variable.parameter.builtin` | variable.builtin |
| `attribute`, `property.definition`, `decorator`, `annotation` | attribute |
| `markup.heading`, `text.title`, `title` | heading |
| `markup.link`, `markup.link.url`, `markup.link.label`, `text.uri`, `text.reference`, `string.special.url` | link |
| `markup.raw`, `text.literal` | raw |
| `markup.italic`, `text.emphasis` | emphasis |
| `markup.bold`, `text.strong` | strong |
| `property`, `field`, `variable.member` | property |
| `variable`, `parameter`, `variable.parameter`, `none`, `embedded`, `spell`, `nospell`, `markup`, `text` | default (`None`) |

**R7.** A language's query MUST be compiled at most once per process, on first use, and the
outcome (the compiled query with each capture's face, or the error) kept for the life of the
process.

### Keeping the tree in step

**R8.** A buffer MUST hold a syntax if and only if it has a language. Setting a buffer's
language to the one it has MUST keep its tree; setting another language MUST replace the
syntax with `Syntax::new(language)` (unparsed); setting `None` MUST drop it. A buffer without
a language MUST NOT do any syntax work on an edit.

**R9.** Every insertion into and deletion from a buffer's rope, whoever makes it (typing,
Lisp `ops`, undo, redo, a revert), MUST be reported to its syntax as it is made:

- an insertion of `chars` characters at character `pos` is reported after it, with the rope
  after; a deletion of characters `start..end` before it, with the rope before;
- it becomes a tree-sitter `InputEdit` whose offsets are bytes (UTF-8) of the rope and whose
  points are (0-based line, byte within that line);
- a report of zero characters (`chars == 0`, or `end <= start`) MUST do nothing;
- otherwise the edit MUST be applied to the tree at once (if there is one) and appended to
  the in-flight job's edits (if there is one), the syntax marked stale, and the generation
  increased by 1. No parse happens on an edit.

**R10.** Replacing the whole text (`replace_all`, `replace_rope`) MUST reset the syntax:
the tree dropped, any job abandoned (its thread runs on and its result is discarded), stale,
generation increased by 1.

### Reparsing

**R11.** `update(rope, budget, waker)` MUST do exactly this:

1. if a job is in flight, return `Background`;
2. if not stale, return `Current`;
3. if `budget` is not zero, remember it as the last budget;
4. if the buffer is not slow, `budget` is not zero, and the language's query has been
   compiled (R7), parse incrementally from the edited old tree on the calling thread with a
   deadline of `start + budget` (monotonic clock), giving up there; set slow to
   `elapsed > budget / 2`; if the parse finished, replace the tree, clear stale, increase the
   generation by 1 and return `Parsed`;
5. otherwise start a job (R14) and return `Background`.

**R12.** A tree replaced by a newer one MUST be freed off the calling thread (on one
process-wide thread named `syntax-drop`), or on the calling thread if that thread cannot be
started.

**R13.** After a job's result is taken (R16) and the buffer had an old tree, slow MUST be set
to `took > last budget / 2`, where `took` is the job's parse time. A first parse (no old tree)
MUST NOT change slow. A slow buffer reparses on a thread whatever its budget (R11 step 4).

**R14.** A job MUST run on a new thread named `syntax-NAME` (NAME as in R1) with a clone of
the rope (O(1)) and of the old tree. It compiles the language's query if R7 has not, then
parses with no deadline, sends the tree and its parse time on a channel of capacity 1, and,
if the syntax still waits for it, calls `waker`. A buffer MUST have at most one job. If the
thread cannot be started there is no job, the syntax stays stale, and the next `update`
tries again. The first parse of a language in the process therefore always runs on a thread
(R11 step 4 needs the compiled query).

**R15.** Until a job's tree is taken, highlights MUST come from the old tree as edited by
R9 (positions shifted, structure unchanged); nothing waits for the job.

**R16.** `poll()` MUST NOT block. With no job it returns `false`. If the job's result is
there: take it, apply R13, and if a tree came back apply to it, in order, every edit made
since the job started, set stale to whether there were any, replace the tree (R12), increase
the generation by 1; return `true`. If the job's thread ended without sending, drop the job
and return `false`. Otherwise return `false`.

**R17.** A job whose parse returned no tree MUST leave the old tree, the stale flag and the
generation as they were; the next `update` parses again. (Revised by R49: the next
`update` after an edit.)

**R18.** `finish_now(rope)` MUST wait for the job, if any, take its result as R16 does, and
then, if still stale, compile the query if needed and parse with no deadline; afterwards the
tree matches `rope`. `Editor::finish_syntax` does this for every buffer. Both are for tests
and hosts that draw one frame and exit; the shell MUST NOT call them between keys.

**R19.** A clone of a syntax MUST have the same tree, generation, slow flag and last budget,
no job, empty caches, and be stale if the original was stale or had a job.

### The editor's part

**R20.** `SYNTAX_BUDGET` is 2 ms. The engine MUST call `Editor::update_syntax(SYNTAX_BUDGET)`
before drawing each frame (`render_to_surface` for a non-empty surface, `render_to_frame`,
`submit_offscreen`).

**R21.** `update_syntax(budget)` MUST update the syntax of each shown buffer once, in
ascending buffer id, giving each `budget` minus the time spent since the call began
(saturating at zero, so a buffer reached after the budget is spent goes to a thread, R11).
Buffers not shown MUST NOT be reparsed. It returns whether any update returned `Parsed`.
The waker passed is the editor's background waker.

**R22.** `poll_background` MUST poll the syntax of every buffer that has a job, shown or not,
and report a change if any tree arrived.

**R23.** The frame fingerprint MUST include each shown buffer's generation, so a tree that
arrives from a job (which changes colours, not text) makes a new frame.

### Highlights

**R24.** `highlight_lines(rope, lines)` MUST return exactly `lines.len()` lists, the `i`th
for line `lines.start + i`. A line at or past `rope.len_lines()` gets an empty list. Each
list is sorted, its spans disjoint and non-empty, in bytes of the line without its trailing
`\n` (a `\r` before it is part of the line), and no span has the default face.

**R25.** While there is no tree, or the language's query is not compiled (or failed to
compile), every list MUST be empty.

**R26.** The spans MUST be computed from the captures of the query over the tree, with a
query cursor restricted to bytes `[line_to_byte(start), line_to_byte(end))` of the rope (the
lines clamped to `len_lines`). Each capture paints its node's bytes within that range with
its face (default included) in this order: by node start ascending, then node end
descending, then pattern index ascending. So an inner node paints over an outer one and,
for one node, the last pattern of the query that captures it wins (tree-sitter 0.25's own
highlighter's reading).

**R27.** A line's spans MUST NOT depend on the range of lines asked for.

**R28.** A syntax keeps one cache entry (generation, line range, spans). A call with the
same generation and lines inside the cached range MUST be answered from it. A call with the
same generation whose lines touch or overlap the cached range MUST query only the lines the
cache lacks and keep the union if it is at most `2 × max(lines.len(), 1)` lines, else just
the lines asked for. Any other call queries the lines asked for and caches them. Every
answer MUST equal what a fresh query over the whole buffer gives for those lines.

**R29.** The text leaf MUST ask for the spans of the lines it draws in a window (from the
first line drawn, as many lines as rows drawn) and colour each span with its face's colour
and style from the theme. The colours of a line are laid on in this order, later over
earlier: syntax spans, the faces of text ranges that colour text (later ranges over
earlier), then the `face` text property. A line longer than 4,096 characters in a window
that does not wrap is drawn in the text colour, without syntax colours (rendering's long
lines).

### Breadcrumbs

**R30.** `crumbs(rope, pos)` (`pos` in characters, clamped to the rope's length) MUST return,
outermost first, one label per node, from the smallest node at the byte of `pos` up to the
root, whose kind names a definition in the buffer's language:

| Language | Node kinds and labels |
|---|---|
| rust | `function_item`, `function_signature_item` → `fn NAME`; `impl_item` → `impl TYPE` or `impl TRAIT for TYPE`; `struct_item`, `enum_item`, `union_item`, `trait_item`, `mod_item`, `macro_definition` → `struct`/`enum`/`union`/`trait`/`mod`/`macro` `NAME` |
| python | `function_definition` → `def NAME`; `class_definition` → `class NAME` |
| agda | `module`, `record`, `data` → `module`/`record`/`data` `NAME`; `function` → its name; and the last top-level `module` starting at or before the byte, if not already the outermost crumb |
| typst, markdown | `section` → its heading's text |
| nix | `binding` → its attribute path |
| elisp | `function_definition`, `macro_definition` → its name |
| bash | `function_definition` → its name |

Every other language has none (`has_crumbs` is false) and gets an empty list, as does a
syntax with no tree. A label's text has its runs of whitespace made one space, reads at
most 320 bytes of the node, and is cut to `CRUMB_MAX` (40) characters: a longer one is its
first 39 characters and `…` (U+2026). The answer is cached by (generation, byte).

**R31.** `crumb_starts(rope, pos)` MUST return, in the same order as `crumbs`, the character
offset at which each crumb's node starts. It is not cached.

### The mode and language of a file's buffer

**R32.** Whenever a buffer starts visiting a path (a file visited, a buffer written to a new
name, the visited file moved under it), the core MUST first give it its mode by R34 and R35,
and then run `auto-mode-hook` with the buffer and the path, through which a package may give
it another mode.

**R33.** The built-in mode of each language, its parent and its mode-line name:

| Language | Mode | Parent | Name |
|---|---|---|---|
| rust | `rust-mode` | `prog-mode` | Rust |
| nix | `nix-mode` | `prog-mode` | Nix |
| agda | `agda2-mode` | `prog-mode` | Agda |
| lean | `lean4-mode` | `prog-mode` | Lean 4 |
| typst | `typst-ts-mode` | `text-mode` | Typst |
| latex | `latex-mode` | `text-mode` | LaTeX |
| elisp | `emacs-lisp-mode` | `prog-mode` | Emacs-Lisp |
| markdown | `markdown-mode` | `text-mode` | Markdown |
| racket | `racket-mode` | `prog-mode` | Racket |
| scheme | `scheme-mode` | `prog-mode` | Scheme |
| toml | `toml-ts-mode` | `prog-mode` | TOML |
| json | `json-ts-mode` | `prog-mode` | JSON |
| bash | `sh-mode` | `prog-mode` | Shell |
| python | `python-mode` | `prog-mode` | Python |
| yaml | `yaml-ts-mode` | `prog-mode` | YAML |
| javascript | `js-ts-mode` | `js-mode` | JavaScript |
| typescript | `typescript-ts-mode` | `prog-mode` | TypeScript |
| tsx | `tsx-ts-mode` | `prog-mode` | TSX |
| go | `go-ts-mode` | `prog-mode` | Go |
| c | `c-ts-mode` | `c-mode` | C |
| cpp | `c++-ts-mode` | `c++-mode` | C++ |
| html | `html-ts-mode` | `html-mode` | HTML |
| css | `css-ts-mode` | `css-mode` | CSS |
| lua | `lua-ts-mode` | `prog-mode` | Lua |
| lamd | `lamd-ts-mode` | `prog-mode` | LambekD |
| antt | `antt-ts-mode` | `prog-mode` | AnTT |

`js-mode`, `c-mode`, `c++-mode`, `html-mode` and `css-mode` are built-in modes deriving from
`prog-mode` with the language of their tree-sitter mode; no file gets them by R35.
`zig-mode` and `haskell-mode` derive from `prog-mode` and have no language. Each of these
modes' languages is the one in its row.

**R34.** `auto-mode-alist` is consulted first. The path, as a string (lossy UTF-8, the whole
path as the visit named it, without the backup or version suffix of R41), MUST be matched
against each entry's REGEXP in list order,
REGEXP read in Emacs's regular-expression syntax and searched anywhere in the string
(`\\'` anchors the end). The first entry whose REGEXP matches and whose MODE is a defined
major mode, not defined by a disabled Lisp package, or the stub of R58, wins; entries that
match but name no usable mode are skipped. Matching is case-sensitive first; when no entry wins so, the
entries MUST be tried again in order ignoring case (Emacs's `auto-mode-case-fold`, on by
default; edom has no setting for it).

**R35.** If no entry wins, the mode is edom's own, from the final component of the path
lowercased (ASCII):

1. a literate Agda file (the name ends in `.lagda` or contains `.lagda.`) → `agda2-mode`;
2. else `Language::for_path(path)` (R2, on the path as given without R41's suffix), else
   `Language::for_path` of the lowercased name → that language's built-in mode (R33);
3. else by the text after the last `.` of the lowercased name: `txt`, `text` → `text-mode`;
   `org` → `org-mode`; `zig`, `zon` → `zig-mode`; `hs` → `haskell-mode`;
4. else no mode is given: the buffer keeps the mode and language it had (as Emacs's
   `set-auto-mode` changes the mode only when it finds one). So a buffer written or moved
   to `LICENSE` keeps its mode and language, while one moved to `notes.txt` gets
   `text-mode` and so no language.

**R36.** Giving a buffer a mode (by R34, R35 or the mode's command) MUST give it the language
of the nearest mode in its chain (the mode, then its parents) that has one, where a mode's
language for a file it visits is, first, what the mode's file rule says, else the mode's own
language. `agda2-mode`'s file rule: a name ending in `.lagda` → `latex`; another literate
Agda name → `Language::for_path` of the path (`.lagda.md` → `markdown`, `.lagda.tex` →
`latex`, `.lagda.typ` → `typst`, `.lagda.org` → none); otherwise no rule (so `agda`). If the
chain gives no language and the buffer has none, nothing changes; otherwise the buffer's
language is set to the result (R8), `None` included.

**R37.** Setting `auto-mode-alist` MUST be refused, and the setting keep its value, unless
the new value is a list each of whose entries is a list of exactly two strings whose first
compiles as an Emacs regular expression. MODE is not checked when the setting is set.

**R38.** The control Lisp's `(REGEXP . MODE)` pair MUST reach the core as the two-string list
`(REGEXP MODE-NAME)`; `use-package`'s `#:mode` adds such pairs (decision 0137).

**R39.** Neither the language nor the mode of a file's buffer MAY depend on the file's
contents: there is no `#!`, `-*- mode: -*-` or magic-number detection (Emacs's
`interpreter-mode-alist` and `magic-mode-alist` do not exist).

**R40.** `set_buffer_language(id, language)` MUST fail with `unknown-buffer` for a buffer
that does not exist; otherwise set the language (R8) and turn `evil-tex-mode` on in the
buffer if the language is `latex`, off otherwise. It is in `edom_api`, not in the protocol.

**R41.** Before R34 and R35, a backup or version suffix MUST be taken off the path, as
Emacs's `file-name-sans-versions`: a final `~`, and before it `.~` and a version of ASCII
letters, digits and `-:#@^._` (`notes.org~` and `notes.org.~3~` are `notes.org`).

**R42.** `auto-mode-alist` entries of three elements, Emacs's `(REGEXP FUNCTION NON-NIL)`
(match, strip the match and match again), are not supported: R37 refuses them.

### Hardening (2026-11-21)

Bounds on the editor's thread:

**R43.** No call on the editor's thread MAY query highlights over a line of more than
`edom_core::wrap::LONG_ROWS` (4,096) characters: the text leaf (R29) and every other caller
on that thread (jinx) MUST leave such lines out of the ranges they ask for, and take them
as having no spans. So one call of `highlight_lines` costs O(bytes of the lines asked for,
each at most 4,096 characters, plus the captures over them), whatever the file (regression
class of EN-0020: a 3.5 MB one-line file).

**R44.** R29's long-line exception holds in every window: a line of more than 4,096
characters is drawn without syntax colours whether or not the window wraps (EN-0023).

**R45.** `crumbs` and `crumb_starts` MUST cost O(depth of the tree at the byte, plus 320
bytes read per crumb), not O(depth²): the path from the root to the byte is found once
(a tree cursor going down), not by `Node::parent` from each node (which tree-sitter 0.25
answers by walking down from the root). At most 64 crumbs are returned, the innermost 64
when there are more.

**R46.** A crumb's label MUST have format characters (SEC-0087's set,
`unicode::hides_text`) removed and control characters replaced by spaces before R30's runs
of white space are made one space: a heading or name in the file cannot reorder or hide
the mode line's text.

**R47.** `auto-mode-alist`'s REGEXPs MUST be compiled at most once each per value of the
setting and per case (R34's two passes), not on every visit. Each compiles under the
`regex` crate's default size limit (regex 1.13: 10 MiB of compiled program); one over it
is refused when the setting is set (R37, `Regular expression too big`), and one that fits
case-sensitively but not ignoring case is skipped in the second pass. Matching costs time
linear in the path's length.

Parse threads:

**R48.** A job that is abandoned (R10, R8's language change or drop, a killed buffer) MUST
stop parsing at its parse's next progress callback (a cancel flag the job's
`progress_callback` reads), so at any time the parse threads alive number at most the
buffers with a job, plus those abandoned within one callback interval. Many reverts of a
large file (auto-revert of a growing log) MUST NOT accumulate full-file parse threads.

**R49.** `poll` MUST return `true` only when a tree arrived (R16). A job that returned no
tree (R17) MUST NOT be followed by another job before the next edit (R9) or reset (R10):
R17's "the next `update` parses again" is revised to "the next `update` after an edit".
So no parse is started per frame by a parse that keeps failing.

**R50.** A job's thread that panics MUST leave the syntax as R16's "ended without sending"
says (job dropped, tree, stale flag and generation unchanged), and the editor MUST NOT
start another job for that buffer before its next edit or reset.

Who chooses the mode:

**R51.** Only the owner (init files, `use-package`'s `#:mode`) and native packages MAY set
`auto-mode-alist`: a guarded package's `setopt` of it is `package-set` of a core setting,
refused `not-granted` (`spec/security/principals.md#R17` step 4).

**R52.** As R39 says, nothing in a file chooses its mode, language or settings: no `#!`
line, `-*- mode: -*-` cookie, file-local variables (`Local Variables:`), `.dir-locals.el`
or magic number. Opening a file from an untrusted directory therefore runs only the hooks of
the mode its name gives (R32 to R35) and `auto-mode-hook`.

### Second pass (2026-11-21)

**R53.** Before an OS frame is drawn, `update_syntax` MUST update the buffers that frame's
target shows (its workspace's windows), not only the current workspace's: a buffer shown
only in a parked OS frame (`spec/engine/rendering#R41`) and changed without a key there
(process output, a revert, Lisp) is otherwise drawn from its edited old tree, or with no
colours after a reset, for as long as that frame is not the focused one. "Shown buffer" in
R21 and R23 reads: shown in the frame being drawn.

**R54.** Every tree the syntax lets go of MUST be freed off the editor's thread as R12
says, whatever lets it go: a reset (R10), a change of language or `None` (R8), the
buffer killed. (R12 covers only a tree replaced by a newer one.)

**R55.** The edits kept for an in-flight job (R9, R16) MUST number at most 1,024. At the
1,025th the job MUST be abandoned (R48) and its edits dropped; the old tree, already
edited by every one of them (R9), stays, stale, and the next `update` starts afresh. So
`poll` applies at most 1,024 edits to a job's tree on the editor thread, whatever was
typed or sent while a large file parsed.

**R56.** `highlight_lines`, `crumbs` and `crumb_starts` MUST NOT panic for any tree the
syntax holds and the rope it is asked with, a stale tree included: every byte range they
read from the rope (a predicate's node text, a label) MUST be clamped to the rope's length
and to character boundaries before it is sliced (ropey's `byte_slice` panics off a
boundary).

**R57.** A buffer of more than 64 MiB (67,108,864 bytes, `SYNTAX_MAX_BYTES`) when its
language is set MUST get no language and no tree: it is plain text, as Emacs's tree-sitter
modes refuse a buffer past `treesit-max-buffer-size`. A buffer that grows past it keeps
the language it has.

**R58.** When the winning entry's MODE (R34) is not a defined major mode but the use-package
stub of a mode (`#:modes`, or `#:mode`'s, spec/packages-system/packages.md R37) whose
package is declared, enabled, not disabled by its declaration, and neither loaded nor failed
to load, the package MUST be loaded as running the stub would (packages R71, with CMD the
mode, its failure said in the echo area), the call recorded for the buffer (one per mode and
buffer, at most 16, run as packages R69 says, so the buffer is turned to MODE once the
package has loaded), and the buffer meanwhile given R35's mode, if any (Emacs's autoload of
a mode function, made asynchronous).

**R59.** Markdown is two grammars: one for the blocks (the buffer's tree) and one for the
text in them. The text of each `inline` and `pipe_table_cell` node on the lines asked for
MUST be read with the second (`tree_sitter_md::INLINE_LANGUAGE`, its query then
`syntax/queries/markdown-inline.scm`), and what it finds painted over the first's faces:
`*x*` and `_x_` are `emphasis`, `**x**` and `__x__` `strong`, `` `x` `` `raw`, a link's text
and address `link`, `~~x~~` `comment`, a backslash escape `escape`, and the marks themselves
`punctuation`. A child of kind `block_continuation` (the `> ` or indentation that starts the
next line) is not text: it is left out of what is read and keeps its face. Where two kinds
overlap the innermost has the text (`***x***` is one of them, not both). LaTeX's
`\textbf{x}` is `strong`, `\emph`, `\textit` and `\textsl` `emphasis`, `\texttt` `raw`.

**R60.** Reading text (R59) MUST NOT hold a frame. One call for highlights reads at most
2 ms on the calling thread (`FRAME_BUDGET`, checked by the parser as it goes); a paragraph
that does not fit is read on a thread of its own for at most 250 ms, after which it is taken
to hold nothing, and `poll` returns `true` when what waited is in. Until then it is drawn
with the marks of the text it was before the edit, moved (none, if no text kept shares at
least half of it). What was read is kept by the paragraph's text: a paragraph is read again
only when its text changes. At most 256 paragraphs and 1 MiB of text are kept per buffer
(the half used longest ago goes), and at most 64 wait. Of a paragraph longer than 4,096
bytes, only the blocks of that size the lines asked for touch are read, with one before and
one after: emphasis that opens further away is not seen. After `finish_now` paragraphs are
read where they are asked for (250 ms each at most), so that a host that draws one frame
has them.

## 5. State and persistence

In memory, per buffer with a language: the tree, stale flag, generation, slow flag, last
budget, at most one job (its result channel and the edits made since it started), the
highlight cache (R28) and the breadcrumb cache (R30). Per process: one compiled query per
language (R7), one parser per thread that parses, the `syntax-drop` thread. Per editor: each
buffer's major mode. `auto-mode-alist` is a core setting and persists as settings do.
Nothing of this part is written to disk.

## 6. Errors

| When | Kind | Message |
|---|---|---|
| `auto-mode-alist` set to a value with an entry that is not a list of two strings | `bad-input` | `auto-mode-alist takes pairs of a regular expression and a mode, as ("\\.foo\\'" . foo-mode), not ENTRY` (ENTRY in Rust's debug form) |
| `auto-mode-alist` with a REGEXP that does not compile | `bad-input` | `auto-mode-alist: "REGEXP": Invalid regexp: "WHY"`, WHY being `Malformed regexp`, `Regular expression too big` or the reader's reason |
| `set_buffer_language` of a buffer that does not exist | `unknown-buffer` | `no buffer ID` |

Not errors (nothing is shown): a query that does not compile (the language is drawn
uncoloured and parsed on a thread each time it is stale, R11, R25); a parse thread that
cannot start (R14); an `auto-mode-alist` entry naming no mode (R34).

## 7. Security

This part acts as the core. It checks no grants. Untrusted input reaching it:

- **file contents**, parsed by the grammars' generated C parsers and their hand-written C
  external scanners (in the grammar crates; the `unsafe` of their bindings is theirs, not
  edom's), in edom's own process, unsandboxed: a memory-safety bug in a grammar is one in
  edom, reached by opening a file from a malicious repository (`docs/threat-model.md`
  puts library bugs out of scope beyond keeping them current; the grammars are pinned in
  `syntax/Cargo.toml`). No size bound applies: a job parses with no deadline, so a
  pathological file costs one background thread's CPU until the parse ends (R48 bounds
  abandoned ones), never the editor's thread beyond the budget (R11); highlights, which
  do run there, are bounded by the lines shown (R43) and breadcrumbs by the tree's depth
  (R45). Its text reaches the mode line only through crumbs, cleaned (R46) and cut (R30);
  it never chooses a mode or runs code (R52);
- **file names**, matched by `regex` (linear time in the name's length) and by fixed tables;
- **`auto-mode-alist` regexps**, from init files and native packages only (R51), compiled
  by the `regex` crate (no backtracking; a too-large one is refused by R37, R47).
- **A hostile guarded package** reaches this part only through edits to buffers it may
  edit (R9: each edit costs O(log) on the editor thread and one `InputEdit` kept while a
  job runs) and through modes it defines: `auto-mode-alist` names them only if the owner
  wrote so (R51); a handler of `auto-mode-hook` it added may run its own mode's command,
  as its principal (`spec/security/principals.md#R17` step 5), and nothing more.

Breadcrumb labels copy at most 320 bytes of the file per crumb and show at most 40
characters.

## 8. Performance

| Bound | Measured by |
|---|---|
| The editor's thread spends at most `SYNTAX_BUDGET` (2 ms) per frame in reparses, all shown buffers together, plus the overrun of the one parse whose deadline it reached (tree-sitter checks it in its progress callback) | `bench` scenario `large-syntax` (`bench/src/gate.rs::large_syntax`); 2026-11-20 gate in `docs/design/measurements.md`: submit p99 3.13 ms old, 6.30 ms new; GPU-done p99 10.63 ms (FAIL) |
| An incremental reparse after a keystroke in a 5,078-line Rust file: p50 0.75 ms, p99 4.43 ms | `syntax/examples/measure.rs`, measurements 2026-11-15 |
| Highlights of 60 visible lines: p50 0.58 ms, p99 0.86 ms; a frame that moves only the cursor queries nothing (R28) | same |
| Highlight cost follows the lines shown, not the buffer's size (R26) | `syntax/src/tests.rs::the_highlight_cache_spliced_while_scrolling_matches_a_full_query` (correctness only) |
| Freeing a large tree costs the editor's thread nothing (R12; 5 ms for 4,000 Markdown paragraphs otherwise, EN-0015) | unchecked |
| An edit in a buffer without a language costs nothing (R8) | unchecked |
| Per frame, the editor's thread spends on this part at most: `SYNTAX_BUDGET` plus one overrun (R20, R21); one `highlight_lines` per window over at most its rows' lines, none over 4,096 characters (R43); one crumb walk of O(depth) when the generation or point's byte changed (R45); the edits kept during each finished job, at most 1,024 (R55), applied to its tree (R16); and no tree freed (R12, R54) | unchecked as a whole; R43 and R45 by their own tests; R54 and R55 do not hold (D11, D12) |

The first parse of a language compiles its query (some milliseconds) on a thread. Each job
is a new OS thread; there is no pool. An abandoned job stops at its next progress callback
(R48). `auto-mode-alist`'s regexps are compiled once per value of the setting (R47).
(Before the second pass this paragraph said R43 and R45 did not hold, that abandoned jobs
were not cancelled and that the regexps were compiled on every visit; all three were fixed
on 2026-11-21.)

## 9. Conformance

Test paths are `FILE::test`.

| Rule | Tests |
|---|---|
| R1 | `syntax/src/language.rs::names_round_trip` |
| R2 | `syntax/src/language.rs::files_choose_their_language` (extensions and names; not every row, not case) |
| R3 | unchecked (a property of the build) |
| R4 | `syntax/src/highlight.rs::every_query_compiles`; the fixtures `syntax/src/tests.rs::{rust, nix, agda, lean, typst, latex, elisp, markdown, racket_and_scheme, toml_json_bash_python_yaml, javascript_and_jsx, typescript_and_tsx, go, c_and_cpp, html_css_lua, lamd, antt}` |
| R5 | `syntax/src/highlight.rs::the_faces_are_the_twenty_named_in_order` |
| R6 | `syntax/src/highlight.rs::capture_names_fall_back_to_their_family` |
| R7 | `syntax/src/highlight.rs::every_query_compiles` (compiles; "at most once" unchecked) |
| R8 | `core/src/syntax.rs::a_visited_file_gets_the_language_of_its_name`; keeping the tree for the same language unchecked |
| R9 | `core/src/buffer.rs::the_rope_changes_only_in_the_four_places_that_tell_the_syntax` (the four places are the only ones), `syntax/src/tests.rs::incremental_edits_keep_spans_right`, `syntax/src/tests.rs::a_comment_opened_above_changes_lines_below`, `core/src/syntax.rs::typing_keeps_the_tree_up_to_date` (typing and undo) |
| R10 | `syntax/src/tests.rs::reset_drops_the_tree`; `core/src/buffer.rs::the_rope_changes_only_in_the_four_places_that_tell_the_syntax` (a whole replacement resets) |
| R11 | `syntax/src/tests.rs::incremental_edits_keep_spans_right` (`Parsed`), `syntax/src/tests.rs::a_parse_over_budget_goes_to_a_thread`, `syntax/src/tests.rs::a_parse_on_a_thread_is_picked_up_by_poll` (zero budget) |
| R12 | unchecked |
| R13 | `syntax/src/tests.rs::a_slow_reparse_sends_the_next_to_a_thread` |
| R14 | `syntax/src/tests.rs::a_parse_on_a_thread_is_picked_up_by_poll`; thread names, spawn failure, the first parse of a language unchecked |
| R15 | unchecked |
| R16 | `syntax/src/tests.rs::a_parse_on_a_thread_is_picked_up_by_poll`, `syntax/src/tests.rs::edits_while_a_thread_parses_are_applied_to_its_tree` |
| R18 | `syntax/src/tests.rs::a_parse_over_budget_goes_to_a_thread`, `syntax/src/tests.rs::edits_while_a_thread_parses_are_applied_to_its_tree` |
| R17 | unchecked |
| R19 | unchecked |
| R20 | unchecked (the engine's calls) |
| R21 | `core/src/syntax.rs::typing_keeps_the_tree_up_to_date` (one buffer); the shared budget and "not shown, not reparsed" unchecked |
| R22 | `core/src/syntax.rs::typing_keeps_the_tree_up_to_date` |
| R23 | unchecked |
| R24 | `syntax/src/tests.rs::spans_are_in_bytes_of_their_line` |
| R25 | `syntax/src/tests.rs::reset_drops_the_tree`, `syntax/src/tests.rs::a_parse_on_a_thread_is_picked_up_by_poll` |
| R26 | the language fixtures of R4; `syntax/src/tests.rs::a_comment_opened_above_changes_lines_below` |
| R27 | `syntax/src/tests.rs::a_lines_spans_do_not_depend_on_the_range_asked_for` |
| R28 | `syntax/src/tests.rs::the_highlight_cache_spliced_while_scrolling_matches_a_full_query`, `syntax/src/tests.rs::the_highlight_cache_serves_nearby_ranges_and_forgets_on_an_edit` |
| R29 | `engine/src/render.rs::keywords_are_drawn_in_the_keyword_colour`, `engine/src/leaf.rs::the_face_property_shows_over_the_syntax_colours`, `engine/tests/glyph_atlas.rs::highlighted_code_in_two_windows_at_scale_two_looks_as_vello_draws_it`; the ranges' layer and the long-line rule unchecked |
| R30 | `syntax/src/crumbs.rs::rust_crumbs_name_the_items_around_a_place`, `syntax/src/crumbs.rs::agda_typst_and_markdown_crumbs`, `syntax/src/crumbs.rs::markdown_before_the_first_atx_heading`, `syntax/src/crumbs.rs::a_long_crumb_is_cut`; python, nix, elisp and bash labels unchecked |
| R31 | `syntax/src/crumbs.rs::each_crumb_starts_where_its_definition_does` |
| R32 | `core/tests/emacs_pieces.rs::files_get_their_languages_modes_with_parents_and_the_mode_line_is_unchanged` (visit); write to a new name, move and the hook's order unchecked |
| R33 | `core/src/major_mode.rs::modes_are_named_as_emacs_names_them`, `core/src/major_mode.rs::files_get_the_modes_of_their_languages`, `core/tests/emacs_pieces.rs::files_get_their_languages_modes_with_parents_and_the_mode_line_is_unchanged` |
| R34 | `core/tests/emacs_pieces.rs::a_mode_derives_its_language_layers_and_hooks_from_its_parents`, `::auto_mode_ignores_backup_suffixes_and_tries_again_ignoring_case` (the second try ignoring case), `core/tests/use_package.rs::a_file_of_a_lazy_major_mode_loads_its_package_and_gets_the_mode` (a stub wins); skipping an unusable mode and order among entries unchecked |
| R35 | `core/src/major_mode.rs::files_get_the_modes_of_their_languages`, `core/tests/emacs_pieces.rs::a_literate_agda_file_is_in_agda2_mode_and_highlighted_as_its_text`, `::auto_mode_ignores_backup_suffixes_and_tries_again_ignoring_case` (`MAIN.RS`); step 4 unchecked |
| R36 | `core/tests/emacs_pieces.rs::a_literate_agda_file_is_in_agda2_mode_and_highlighted_as_its_text`, `core/tests/emacs_pieces.rs::a_mode_derives_its_language_layers_and_hooks_from_its_parents` |
| R37 | `core/tests/emacs_pieces.rs::auto_mode_alist_takes_pairs_of_a_regexp_and_a_mode` |
| R38 | `lisp/control/tests/control-test.rkt` (the `use-package` `#:mode` case, decision 0137) |
| R39 | unchecked |
| R40 | `core/tests/evil_tex.rs::latex_files_get_evil_tex_and_its_keys_say_so`; `unknown-buffer` unchecked |
| R41 | `core/tests/emacs_pieces.rs::auto_mode_ignores_backup_suffixes_and_tries_again_ignoring_case` |
| R42 | `core/tests/emacs_pieces.rs::auto_mode_alist_takes_pairs_of_a_regexp_and_a_mode` (refusal of other shapes) |

| R43 | `syntax/src/tests.rs::a_line_over_long_line_characters_is_not_queried_and_has_no_spans` |
| R44 | unchecked |
| R45 | `syntax/src/crumbs.rs::tests::crumbs_are_found_going_down_once_and_at_most_sixty_four` |
| R46 | `syntax/src/crumbs.rs::tests::a_crumb_has_no_format_characters_and_no_controls` |
| R47 | `core/src/major_mode.rs::tests::an_auto_mode_regexp_is_compiled_once` (compiling once); `core/tests/emacs_pieces.rs::auto_mode_alist_takes_pairs_of_a_regexp_and_a_mode` checks the refusal of a bad REGEXP; the size limit unchecked |
| R48 | `syntax/src/syntax.rs::job_tests::a_cancelled_parse_stops_at_once` |
| R49 | `syntax/src/syntax.rs::job_tests::a_job_that_ends_without_a_tree_is_not_followed_by_another_before_an_edit` |
| R50 | `syntax/src/syntax.rs::job_tests::a_job_that_ends_without_a_tree_is_not_followed_by_another_before_an_edit` |
| R51 | `core/tests/principals.rs::a_guarded_package_sets_only_its_own_settings` (a guarded package's `package-set` of another's setting); `auto-mode-alist` itself unchecked |
| R52 | unchecked |
| R53 | unchecked |
| R54 | unchecked |
| R55 | `syntax/src/syntax.rs::job_tests::a_job_keeps_at_most_the_bound_of_edits_and_is_let_go_past_it` |
| R56 | unchecked |
| R57 | `core/src/syntax.rs::tests::a_buffer_past_64_mib_is_plain_text` |
| R58 | `core/tests/use_package.rs::a_file_of_a_lazy_major_mode_loads_its_package_and_gets_the_mode`; the 16 cap and the failure message unchecked |
| R59 | `syntax/src/tests.rs::markdown_text_shows_its_emphasis`, `syntax/src/tests.rs::markdown_text_in_lists_quotes_and_tables` (seen failing first: the `>` of the next line was `strong`), `syntax/src/tests.rs::markdown_emphasis_follows_typing`, `syntax/src/tests.rs::latex` |
| R60 | `syntax/src/tests.rs::text_slow_to_read_never_holds_the_frame`, `syntax/src/tests.rs::markdown_text_is_read_only_near_the_lines_asked_for`, `syntax/src/inline.rs::marks_move_with_an_edit`, `syntax/src/inline.rs::what_is_kept_is_bounded` |

Unchecked in full: R3, R12, R15, R17, R19, R20, R23, R39, R44, R52, R53 to R56; in part: R2, R7,
R8, R14, R21, R29, R30, R32, R34, R35, R40, R47, R51.

### Tests to tag

None: every test the table cites carries its `spec:` comment.

## 10. Divergences

- **D3** R29 says the long-line exception is for "a window that does not wrap"; the code
  draws a long line without syntax colours in wrapping windows too
  (`engine/src/leaf.rs:823`, EN-0023). R44 states what the code does; R29 is to read so.
- **D9** Resolved (leftovers, the owner's decision): past 64 MiB a buffer is plain text (R57).

Found by the second hardening pass (2026-11-21):

- **D10** R53 is not done. `core/src/syntax.rs:61` takes the buffers of
  `Editor::windows()`, the current workspace's (`core/src/window/mod.rs:409`), and
  `Engine::render_to_surface` calls it (`engine/src/engine.rs:1204`) for whichever OS
  frame it draws (`use_frame`, `engine/src/engine.rs:299`, changes no workspace). A
  buffer shown only in a parked frame is never reparsed while it stays parked.
- **D11** Resolved (third round, 2026-11-22), unchecked by a test: `Syntax::reset` and `Syntax`'s `Drop` send the tree to the dropping thread. As found: R54 is not done. `Syntax::reset` drops the tree on the calling thread
  (`syntax/src/syntax.rs:285`, `self.tree = None`), and a language change or a killed
  buffer drops the whole `Syntax` there (R8); EN-0015 measured 5 ms for the tree of 4,000
  Markdown paragraphs. Every revert of a large file (auto-revert of a growing log) pays it
  on the editor thread.
- **D12** Resolved (third round): at the 1,025th edit the job is let go (`MAX_JOB_EDITS`). As found: R55 is not done. `syntax/src/syntax.rs:241` pushes every edit onto
  `job.edits` without bound, and `finish` applies them all in `poll` on the editor
  thread. A Lisp loop or a paste-heavy macro during a long first parse makes that one
  `poll` cost every edit's `Tree::edit`.

### Ninth pass (2026-11-24)

- **D13 (R51; test does not cross the boundary).** R51's test
  (`core/tests/principals.rs::a_guarded_package_sets_only_its_own_settings`) runs
  `package-set` through `run_command_for_invoke_by` in the core with the principal
  given; a guarded package's `setopt` of `auto-mode-alist` or `run-command package-set`
  arrives through the Lisp host, which is not exercised, and `auto-mode-alist` itself is
  unchecked. Found by reading.
