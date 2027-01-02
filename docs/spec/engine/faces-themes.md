# Faces, themes and mode-line segments

Written from the code as of 2026-11-21: `core/src/faces.rs`, `core/src/theme/`,
`core/src/mode_line.rs`, `core/src/session.rs` (the theme's part), `engine/src/leaf.rs`
(`FaceColors`), `engine/src/view.rs` (`theme_css`, `page_css`, `segments`),
`engine/src/view/fit.rs`, `engine/src/modeline.rs`, `engine/src/engine/clicks.rs`,
`shell/src/appearance.rs`, `lisp/control/main.rkt` (`defface`), `lisp/runtime/api.rkt`
(`register-face!`, SEC-0106), `packages/api/src/ed/window.rs`. Decisions 0019, 0021, 0022,
0032, 0033, 0035, 0149, 0150.

## 1. Scope

This part is responsible for:

- the **face registry**: defining faces (the core's, a package's, the control Lisp's
  `defface`), inheritance, colours relative to the theme, and resolving every face against
  the current theme into a table the renderer draws;
- **themes**: the theme file format, the seventeen built-in themes, the owner's themes
  directory, contrast checking, choosing a theme (`theme`, `auto-themes`, `theme-cycle`,
  `load-theme` with preview), what the session keeps, and the stylesheet a theme becomes;
- **mode-line segments**: their registration, order, place, priority (fitting a narrow
  window), the colour of their face, and what a click on them or on a part the core draws
  runs.

It is not responsible for: which parts of the mode line exist besides segments and how they
are laid out (`spec/engine/rendering.md`), the syntax highlighter that produces syntax faces
(`spec/engine/syntax.md`), terminals' use of the theme's sixteen colours, fonts and text
scale, or the `face` text property's storage and undo (the core's text properties).

## 2. Terms

- **Face**: a name the `face` text property, a range (overlay) or a segment may take, with
  an optional foreground, background, italic and bold.
- **Syntax face**: one of the 20 faces of `edom_syntax::Face::ALL`, in this order:
  `keyword`, `string`, `comment`, `type`, `function`, `constant`, `number`, `operator`,
  `punctuation`, `variable.builtin`, `attribute`, `heading`, `builtin`, `escape`, `link`,
  `raw`, `emphasis`, `strong`, `docstring`, `property`. In a theme file the `.` is written
  `-` (`variable-builtin`); in the face registry the name keeps its `.`.
- **Owner of a definition**: the package whose code is being recorded when the definition is
  made (`packages.recording()`), or the core (`None`). The control Lisp's definitions are
  kept apart as **Lisp faces**.
- **Theme**: a `ThemeSpec`: name, kind (light or dark), doc, a **palette** of 38 named
  colours (`COLOR_NAMES`), 20 syntax face styles, 16 terminal colours, `cursor-glow`,
  `spell-underline`, and `css`.
- **Theme colour name**: one of `COLOR_NAMES`: `background`, `foreground`, `cursor`,
  `cursor-text`, `selection`, `echo-background`, `echo-foreground`, `mode-line-background`,
  `mode-line-foreground`, `mode-line-inactive`, `mode-line-inactive-foreground`, `dim`,
  `mode-line-dim`, `popup-background`, `accent-tint`, `accent-text`, `state-text`,
  `insert-state`, `visual-state`, `amber`, `error`, `success`, `warning`, `link`,
  `diff-added`, `diff-removed`, `diff-changed`, `heading`, `bookmark`, `spell`, `info`,
  `match`, `margin`, `line-number`, `line-number-current-line`, `divider`, `border`, `key`.
- **Contrast**: WCAG 2's ratio `(L1 + 0.05) / (L2 + 0.05)`, L the relative luminance with
  the sRGB threshold 0.04045 (`core/src/theme/spec.rs::contrast`), from 1 to 21.
- **Shown theme**: the theme `Editor::theme` returns (R35).
- **Segment**: a `ModeLineSegment`: a name, a place (`Left`/`Right`), an order, a priority
  and a function `(editor, buffer) -> Vec<SegmentText>`. A **piece** is one `SegmentText`:
  text, optional face, optional icon, optional command with optional prefix argument.
- **Colours** are `0xRRGGBB` integers; `#rrggbb` is their written form (exactly six hex
  digits, either case).

## 3. Interface

### Commands

| Command | Effect | Default keys | Contract |
|---|---|---|---|
| `describe-face` | pure | none | R13 |
| `describe-theme` | pure | none | R64 |
| `list-faces-display` | local | none | R15 |
| `load-theme` | local | none | R37, R38 |
| `toggle-theme` | local | none | R40 |
| `theme-next` | local | none | R41 |
| `theme-previous` | local | none | R41 |
| `theme-random` | local | none | R42 |
| `set-theme-cycle` | local | none | R34 |
| `set-auto-themes` | local | none | R43 |
| `toggle-italic-constructs` | local | none | R44 |
| `theme-reload` | local | none | R31 |
| `goto-line` | local | `M-g g`, `M-g M-g` (global) | target of a click on the position (R60) |
| `breadcrumb-jump` | local | none | target of a click on a crumb (R60) |
| `describe-mode` | pure | `C-h m` (global) | target of a click on the mode (R60) |

edom binds no key to the theme commands; decision 0033's keys are the owner's
configuration (decision 0035; `tests/example-config/src/lib.rs` binds them as the owner's
init file does).

### Settings (core settings; set by command, `setopt` in an init file, or the session)

| Setting | Type | Default | Contract |
|---|---|---|---|
| `theme` | string | `"auto"` | R32 |
| `auto-themes` | list of two strings | `("edom-light" "edom-dark")` | R33 |
| `theme-cycle` | list of strings | `("ember" "abyss" "graphite" "orchid" "nightshift" "paper" "meadow" "porcelain" "sandstone" "beacon")` | R34 |

The italic of constructs is not a setting: it is state toggled by
`toggle-italic-constructs`, on at start (R44).

### Rust API (`edom_core`, re-exported by `edom_api` where noted)

- `FaceSpec { name, doc, inherit, foreground, background, italic, bold }` with builders
  `new`, `inherit`, `foreground`, `background`, `italic`, `bold` (`edom_api`).
- `FaceColor::{Theme(String), Fixed { light, dark }, Tint { light, dark }}` (`edom_api`).
- `FaceTable::resolve(specs, theme, italic_constructs)`, `FaceTable::core`, `get`, `iter`.
- `Editor::define_face(spec) -> Result<(), WireError>` (R1, R3); `Ed::define_face` in
  `edom_api`, to be called in a package's `enable`.
- `Editor::lisp_define_face(spec)` (R4), called for protocol 18's `define-face`.
- `Editor::face_specs`, `face_table` (R12), `faces`, `face(name)` (`FaceInfo`), `Ed::faces`,
  `Ed::face`, `describe_theme_page(name)` (R64).
- `edom_core::tint(background, hue, text)` and `TINT_CONTRAST` (4.6, R11); `contrast`,
  `luminance`, `blend`,
  `parse_color`, `builtin_themes`, `builtin_theme`.
- `Editor::theme`, `theme_named`, `themes`, `theme_choice`, `set_theme_choice`,
  `set_system_appearance`, `load_theme`, `toggle_theme`, `theme_step`, `theme_random`,
  `set_auto_themes`, `theme_cycle`, `set_theme_cycle`, `set_themes_dir`, `reload_themes`,
  `italic_constructs`, `set_italic_constructs`, `theme_previewed`, `note_theme_from_init`.
- `ModeLineSegment::new(name, place, order, priority, show)`,
  `Editor::define_mode_line_segment` (R52); in `edom_api`:
  `Ed::define_mode_line_segment(name, place, order, priority, show)` with
  `show: fn(&Ed, BufferId) -> Vec<SegmentText>`, and `mode_line::{SegmentPlace, SegmentText}`.
- `Editor::mode_line_segments(buffer) -> Vec<ShownSegment>` (R54),
  `mode_line_segment_command(buffer, name, index)` (R59), `packages_mode_line_click(buffer,
  part)` (R60).
- Service `ModeLineClick: (buffer, part: &str) -> Option<(String, Option<i64>)>` (R60).

### Protocol and Lisp

- Protocol 18 request `define-face` (Lisp to core): fields `id`, `name`, `doc`, optional
  `inherit`, `foreground` (zero, one or two strings), `background` (likewise), `italic`,
  `bold`. Reply `(ok #t)`. Core contract: R4, R20.
- Control Lisp `(defface FACE SPEC DOC)` (R16 to R19); `put-text-property`,
  `add-face-text-property` and `overlay-put` with `'face` name faces.

## 4. Behaviour

### Defining faces

- **R1** A face's name MUST be non-empty and consist only of ASCII letters, digits, `-`,
  `_`, `/` and `.`. `define_face` and `lisp_define_face` MUST refuse any other name with
  `BAD_INPUT` and leave the registry unchanged.
- **R2** The definitions in force are, in order: the core's faces (the 20 syntax faces in
  `Face::ALL` order, then `diff-added`, `diff-removed`, `diff-hunk-heading`,
  `diff-file-heading`, `section-heading`, `shadow`, `transient-key`, `transient-value`, `match`,
  `mode-line-error`, `mode-line-warning`, `mode-line-success`), then the definitions made
  by `define_face` in the order made, then the Lisp faces in the order made. The core's
  non-syntax faces set exactly: `diff-added` fg theme `diff-added`; `diff-removed` fg
  `diff-removed`; `diff-hunk-heading` fg `diff-changed`; `diff-file-heading` fg `heading`;
  `section-heading` fg `heading`; `shadow` fg `dim`; `transient-key` fg `diff-changed`;
  `transient-value` fg `bookmark`; `match` bg `match`; `mode-line-error` fg `error`;
  `mode-line-warning` fg `amber`; `mode-line-success` fg `success`.
- **R3** `define_face(spec)` MUST remove any earlier definition of the same name with the
  same owner and append `spec` with the current owner. Definitions of that name by other
  owners MUST be kept.
- **R4** `lisp_define_face(spec)` MUST remove any earlier Lisp face of the same name and
  append `spec` to the Lisp faces.
- **R5** Where a name has more than one definition in force, the last in R2's order MUST
  be the one resolved and listed. `Editor::faces` MUST list each name once, at the place of
  its first definition, with the attributes and package of the last.
- **R6** Disabling a package MUST remove every definition it owns; an earlier definition of
  the same name by another owner MUST then be in force again.
- **R7** `reload-init` (`Editor::forget_lisp`) MUST remove every Lisp face.

### Resolving faces against a theme

- **R8** A face's starting value: for a syntax face's name, foreground = the theme's colour
  for that syntax face, no background, italic = the theme's italic for it OR
  (italic of constructs on AND the face is `comment`, `docstring` or `keyword`), bold = the
  theme's bold; for any other name, nothing set, italic and bold false. A name with no
  definition resolves to nothing set.
- **R9** If the definition names `inherit`, the parent is not the face itself, and fewer
  than 16 inheritance steps were taken, the parent is resolved (R8 to R10, recursively) and
  foreground and background become the starting value's where set, else the parent's;
  italic and bold become the starting value's OR the parent's. Then the definition's own
  attributes apply: a foreground or background whose colour resolves (R10) replaces the
  value so far, one that does not resolve leaves it; `italic` or `bold` given as true or
  false replaces the value so far. A cycle of inheritance therefore ends after 16 steps.
- **R10** A colour resolves in a theme as follows. `Theme(name)`: the palette colour of
  that name if `name` is a theme colour name, else the syntax face's colour if `name` is a
  syntax face's name, else nothing (the palette wins for `heading` and `link`, which are
  both). `Fixed { light, dark }`: `dark` in a dark theme, else `light`. `Tint { light,
  dark }`: `tint(background, hue, foreground)` with the theme's background and foreground
  and the hue for the theme's kind.
- **R11** `tint(b, h, t)` MUST return, for the first `k` in 16, 15, ..., 1 for which the
  colour with each channel `(b·(16−k) + h·k) / 16` (integer division) has contrast with `t`
  of at least `TINT_CONTRAST` (4.6: AA's 4.5 and a margin), that colour; and `b` if none
  has. Code, tests and decisions use this one number.
- **R12** `Editor::face_table` MUST return a table equal to `FaceTable::resolve` of the
  definitions in force, the shown theme and the italic of constructs. It MAY return the
  same table (the same `Arc`) while the shown theme is the same `Arc`, the italic of
  constructs is unchanged, and no definition was added or removed; every `define_face`,
  `lisp_define_face`, package disable and `reload-init` counts as a change.

### describe-face and list-faces-display

- **R13** `describe-face` with a string argument naming a face MUST show in `*Help*` the
  lines `Face: NAME`, an empty line, the doc, an empty line, `Defined by the package P.`
  when a package defined it, and `In the theme T: COLOURS.` (T the shown theme's name,
  COLOURS per R14). A string that names no face MUST fail with `No face NAME`; another
  value MUST fail with `describe-face takes a face's name, not VALUE`. With no argument it
  MUST read a face in the minibuffer: prompt `Describe face: `, candidates the faces in
  `Editor::faces` order, kept in that order, category `face`, a match required, and then
  run itself with the name read.
- **R14** A face's colours in words are, space-separated: `#rrggbb` of the foreground if
  set, `on #rrggbb` of the background if set, `italic` if italic, `bold` if bold; or `the
  text's own` when none of these.
- **R15** `list-faces-display` MUST write into the buffer `*Faces*` (created read-only in
  `help-mode` in the current workspace when absent) one line per face of `Editor::faces`,
  in order: the name left-aligned and padded to the longest name, two spaces, the sample
  `abcdefghijklm NOPQRSTUVWXYZ 0123`, two spaces, the colours (R14), a newline. The `face`
  property over each sample MUST be the face's name. It then MUST switch to the buffer.

### The control Lisp's defface

- **R16** `(defface FACE SPEC DOC)`: FACE MUST be an identifier, DOC a string, SPEC a list
  of clauses `(DISPLAY ATTRIBUTE VALUE ...)` with an even number of items after DISPLAY.
  DISPLAY `t` or `default` applies to every theme; a list containing `(background dark)`
  applies to dark themes; one containing `(background light)` to light ones; any other list
  to every theme; anything else is an error. ATTRIBUTE MUST be one of `:foreground`,
  `:background`, `:inherit`, `:weight`, `:slant`; any other is refused with
  `FACE: edom does not draw KEY (it draws :foreground, :background, :inherit, :weight and
  :slant)`. A later clause's value for the same display class and attribute replaces an
  earlier one.
- **R17** Each colour attribute is taken for light themes from a light clause, else an
  every-theme clause, and likewise for dark. Each value MUST be a string. Neither given:
  no colour; both equal: one colour; both given: `(light dark)`; only one given: that one
  colour (for both kinds, R20).
- **R18** `:weight` and `:slant` are read as R63 says: `bold` (`italic`) is true, `normal`
  or `regular` false, absent unset, anything else an error. `:inherit` is read the same
  way. Emacs's face names map to edom's (for `:inherit` and for `put-text-property`'s,
  `add-face-text-property`'s and `overlay-put`'s `face`): `font-lock-keyword-face`
  `keyword`; `-string-face` `string`; `-comment-face` and `-comment-delimiter-face`
  `comment`; `-type-face` `type`; `-function-name-face` and `-function-call-face`
  `function`; `-constant-face` `constant`; `-number-face` `number`; `-operator-face`
  `operator`; `-punctuation-face`, `-bracket-face`, `-delimiter-face` and
  `-misc-punctuation-face` `punctuation`; `-builtin-face` `builtin`;
  `-preprocessor-face` `attribute`; `-escape-face` `escape`; `-doc-face` `docstring`;
  `-property-name-face` and `-property-use-face` `property`; another symbol is its name.
- **R19** `defface` MUST register the face in the runtime (replacing a runtime face of the
  same name), send `define-face`, and return FACE.
- **R20** The core MUST read `define-face`'s colours as: none, no colour; one string,
  `#rrggbb` as `Fixed` with that colour for both kinds, else a theme colour name or a
  syntax face's name as `Theme`, else refused with `NAME: foreground|background "V" is
  neither #rrggbb nor a theme's colour`; two strings, both `#rrggbb` (else the same
  refusal), as `Fixed { light, dark }`; more, refused with `NAME: foreground|background
  takes one colour, or one for light and one for dark`.
- **R21** For a guarded package (SEC-0106), the runtime MUST refuse `defface` with
  `P may not define face NAME: WHY` when: the name is longer than 128 characters; the doc
  is longer than 4096 characters; the name was defined by the owner or another package
  (`the owner defined it`, `Q defined it`); the package already defined 512 faces and this
  name is new; or, for light themes (text #000000 on #ffffff) or dark themes (#ffffff on
  #000000), taking each colour's variant for that kind: foreground and background both
  `#rrggbb` with contrast under 3 (`its foreground and background are too alike on K
  themes`), a `#rrggbb` foreground and no background with contrast under 3 against the
  kind's background (`its foreground is too close to the background of K themes`), a
  `#rrggbb` background and no foreground with contrast under 3 against the kind's text
  (`its background is too close to the text of K themes`). A theme colour name passes. The
  owner (no package) and unguarded packages are not checked.

### Theme files and the themes known

- **R22** edom MUST build in exactly seventeen themes, each read from its file at first use:
  `edom-light`, `edom-dark`, `ember`, `abyss`, `graphite`, `orchid`, `nightshift`,
  `paper`, `meadow`, `porcelain`, `sandstone`, `beacon`, `dracula`, `challenger-deep`,
  `panda-night`, `neon-dusk`, `deep-purple`, each file's theme named as the file, each
  with a non-empty doc. `dracula` and `challenger-deep` carry those themes' published
  palettes (both MIT), changed only where R27's contrast needs it, and each file says what
  was changed. `panda-night`, `neon-dusk` and `deep-purple` are edom's own palettes, dark
  in the spirit of Panda, Synthwave '84 and Shades of Purple, and carry no published one.
- **R23** A theme file MUST be read by the grammar of section 5. It MUST be refused with a
  reason (section 6) when: it does not parse; it is not a list starting with the symbol
  `theme` and a string name; the name is not `[a-z][a-z0-9-]*` of at most 40 bytes; an
  entry is not a non-empty list starting with a symbol; an entry key is unknown; `kind`,
  `doc`, `cursor-glow`, `spell-underline` or `css` has other than one value or a value of
  the wrong type; a colour name or face name is unknown; a colour is not `#rrggbb`; a face
  flag is other than `italic` or `bold`; `terminal` has other than sixteen colours; `css` is
  longer than 64 KiB (bytes); `kind` is missing; `background`, `foreground` or `cursor` is
  missing. A later entry (or colour, or face) of the same key replaces an earlier one.
- **R24** Colours a file does not name MUST be made from the others, in this order (blend
  = channel-wise integer mean; "dark" = the theme's kind):
  `cursor-text` = background; `selection` = blend(bg, blend(bg, cursor));
  `echo-background` = blend(bg, blend(bg, blend(bg, fg))); `echo-foreground` = fg;
  `mode-line-background` = blend(echo-bg, blend(echo-bg, echo-fg));
  `mode-line-foreground` = echo-fg; `mode-line-inactive` = blend(echo-bg, mode-line-bg);
  `dim` = dark ? blend(echo-fg, blend(echo-fg, echo-bg)) : blend(echo-fg, echo-bg);
  `mode-line-inactive-foreground` = dim;
  `mode-line-dim` = blend(ml-fg, blend(ml-fg, ml-bg));
  `popup-background` = blend(echo-bg, bg);
  `accent-tint` = blend(B, blend(B, blend(B, cursor))) with B = echo-bg if dark else
  #ffffff; `accent-text` = dark ? cursor : blend(cursor, fg); `state-text` = cursor-text;
  `insert-state` #2f7a33 / #a6d99e (light / dark); `visual-state` #9a5b00 / #e3cb74;
  `amber` #5c3b00 / #e3cb74; `error` #8e1414 / #ffb4a8; `success` #155c25 / #a6d99e;
  `warning` #8e1414 / #ffb4a8; `link` #1a4fb0 / #8ec2ff; `diff-added` #22863a / #9dd69a;
  `diff-removed` #b31d28 / #f4858f; `diff-changed` = cursor; `heading` #6f42c1 / #d9a4f2;
  `bookmark` #007a80 / #6fcad2; `spell` #e0a030; `info` #4090e0; `match` = selection;
  `margin` = bg; `line-number` = the first of 32 mixes from bg toward fg (in 32nds) with
  contrast at least 3.5 on bg, else fg; `line-number-current-line` = fg; `divider` = dim;
  `border` = blend(echo-fg, echo-bg); `key` = dark ? cursor : blend(cursor, fg).
- **R25** Syntax faces a file does not name MUST take: for the first twelve (`keyword` to
  `heading`), `edom-light`'s or `edom-dark`'s colour by kind, upright and regular;
  `builtin` as `function`; `escape` as `constant`; `link` and `raw` as `string`;
  `docstring` as `comment` (each as named in the file, else as completed); `emphasis` fg
  italic; `strong` fg bold; any other fg plain. `terminal` defaults to the kind's sixteen
  (`LIGHT_TERMINAL`, `DARK_TERMINAL`); `cursor-glow` to false; `spell-underline` to `wave`;
  `css` to empty.
- **R26** A theme's contrast problems are: every pair of `ThemeSpec::text_pairs` (text
  colour on the background it is drawn on: buffer text, selection, match, cursor, echo
  area, dim, which-key keys, selected candidate, workspaces, mode lines active and inactive
  with their dim text, the workspace box, the evil state edges, popup and its annotation,
  page links, receding text, the current line number, diff and vc colours, errors,
  warnings, a loaded envrc, "not secure" and a running command on active (and for the last
  two inactive) mode lines, each syntax face on the background and on the popup, and each
  terminal colour on the background except black on a dark theme, white and bright white
  on a light one and bright black) with contrast under 4.5, said as
  `WHAT: #TEXT on #UNDER is R:1` (R to two decimals); and terminal colour 8 or
  `line-number` under 3.0 on the background, said as `WHAT: #C on #BG is R:1, under 3:1`.
- **R27** Every built-in theme MUST have no contrast problems, and `beacon` MUST hold every
  pair of `text_pairs` at 7:1 or more. With every package enabled, every face of the
  registry except those named `mode-line-*` MUST, in every built-in theme, have its
  foreground (else the theme's text) at 4.5:1 or more on its background (else the theme's
  background).
- **R28** The owner's themes MUST be read from the directory the front end names (in the
  app, `themes/` beside the session file; none for measured, scripted or timed runs): the
  files directly in it whose extension is exactly `theme`, in path order, at most the first
  256. A file larger than 256 KiB, one that cannot be read, one that is refused (R23), and
  one whose theme name an earlier file of the directory already gave MUST be left out, each
  said as a message (echo area and `*Messages*`). A theme with contrast problems MUST be
  loaded and said. A directory that cannot be listed gives no themes and no message.
- **R29** A theme name MUST be looked up among the owner's themes first, then the built-in
  ones: an owner's theme with a built-in's name replaces it. `Editor::themes` lists the
  built-in names in R22's order (each the owner's replacement where there is one), then the
  owner's other themes in file order.
- **R30** A `;` inside a string of a theme file MUST be kept; outside strings it starts a
  comment that runs to the end of the line.
- **R31** `theme-reload` MUST read the directory again (R28), replacing the owner's themes,
  and say `N theme files loaded`, N the number loaded. A theme shown that is gone falls
  back per R35.

### Choosing a theme

- **R32** Setting `theme` to a value other than `auto` MUST fail with `No theme named N;
  M-x load-theme lists them` when N names no theme, leaving the setting as it was. On
  success: when `auto-themes`' entry for the theme's kind is not N, that entry becomes N;
  the session is marked changed; and when the setting was set by an init file, the init
  file's choice is noted (R46).
- **R33** `auto-themes` MUST be a list of exactly two strings (else `auto-themes takes a
  light theme and a dark theme`), each naming a theme (else `No theme named N`) of the kind
  of its place, light first (else `N is a K theme, not a K' one`).
- **R34** Every name of `theme-cycle` MUST name a theme (else `No theme named N`, the
  setting unchanged). `set-theme-cycle` takes names, or one list of names (a non-string is
  refused with `theme names are strings, not V`); no names fails with `The cycle needs a
  theme`; on success it says `Theme cycle: N1 N2 ...`.
- **R35** The shown theme MUST be: while `load-theme` previews a name, that theme (or for
  `auto`, `auto-themes`' entry for the system's appearance); otherwise the theme `theme`
  names, or for `auto` that entry. If that name names no theme, the shown theme MUST be the
  `auto-themes` entry for the system's appearance, and if that names none, `edom-light` or
  `edom-dark` by the system's appearance. The system's appearance is light until the front
  end says otherwise.
- **R36** `theme_choice` MUST be `Auto` when `theme` is `auto`, `Dark` when it names a dark
  theme, and `Light` otherwise.
- **R37** `load_theme(name)` MUST trim white space; `light` and `dark` (any case) stand for
  `auto-themes`' light and dark entries; any other name is lower-cased; then it sets
  `theme` (R32).
- **R38** `load-theme` with a string argument MUST load it (R37) and say the theme (R39); a
  non-string argument fails with `load-theme takes a name, not V`. With no argument it MUST
  open a prompt `Load theme: ` whose candidates are every theme, ordered by position in
  `theme-cycle` (those not in it after, in `Editor::themes` order), then `auto`, with the
  shown theme's candidate moved first; a match is required; category `themes`; sorted by
  use under `themes`. While that prompt is open, after every command the selected
  candidate, if it is `auto` or names a theme, MUST become the previewed name; when the
  prompt has closed the preview MUST end, so `C-g` shows the theme chosen before. Accepting
  a name MUST end the preview, load the name and say the theme.
- **R39** After `load-theme`, `toggle-theme`, `theme-next`, `theme-previous`,
  `theme-random` and `set-auto-themes`, the message MUST be `Theme: auto (K now: NAME)` (K
  `light` or `dark`, the shown theme's kind) when the choice is `auto`, else
  `Theme: NAME`.
- **R40** `toggle-theme` MUST load `auto-themes`' dark entry when the shown theme is light,
  else its light entry.
- **R41** `theme-next` (`by` = 1) and `theme-previous` (`by` = −1) MUST load the cycle's
  entry at `(i + by) mod len` when the shown theme is at position `i` of the cycle, else
  its first entry for `theme-next` and its last for `theme-previous`. An empty cycle fails
  with `The theme cycle is empty`.
- **R42** `theme-random` MUST load a theme of the cycle other than the shown one, chosen at
  random; when the cycle holds no other, it behaves as a step of 0.
- **R43** `set-auto-themes` MUST take exactly two names (else `set-auto-themes takes a light
  theme and a dark theme`) and set `auto-themes` (R33).
- **R44** The italic of constructs MUST be on at start. `toggle-italic-constructs` with no
  argument flips it, with `#t` or `#f` sets it, with anything else fails with
  `toggle-italic-constructs takes #t or #f, not V`; it says `Italic constructs on|off`.
- **R45** The front end MUST tell the editor the system's appearance at start and on every
  change while the window follows the system; it MUST give the window the light or dark
  appearance when `theme_choice` is `Light` or `Dark`, and take the window's own appearance
  away for `Auto`, and only when the choice changed since the last time. Web views follow
  the window's appearance.
- **R46** The session MUST keep `theme` unless it is `auto`, the light entry of
  `auto-themes` unless it is `edom-light`, and the dark entry unless it is `edom-dark`
  (section 5). On restore: a kept light or dark entry MUST be applied only when it names a
  theme of that kind; then, if an init file set `theme` while it loaded, nothing more;
  otherwise a kept `theme` that names a theme, or is `light` or `dark`, MUST be loaded, and
  any other (or none) MUST set `theme` to `auto`.

### What the renderer draws of themes and faces

- **R47** A theme's stylesheet over the window MUST be one `:root` rule declaring, for each
  theme colour name in `COLOR_NAMES` order, `--NAME: #rrggbb;`, then `--icon-code`,
  `--icon-prose`, `--icon-proof` and `--icon-lisp` as the syntax faces `function`, `type`,
  `constant` and `keyword`; followed, when the theme's `css` is not empty, by a newline and
  that `css`. It comes after the built-in `ui.css`.
- **R48** Documents without a stylesheet of their own (the reader's article, plain HTML)
  MUST get no theme sheet when the theme's background is #ffffff, else
  `html { color: FG; background-color: BG; } marker, img { color: DIM; } a:link { color:
  LINK; }`.
- **R49** A span of the `face` text property whose value is a string naming a face of the
  renderer's table MUST be drawn in every attribute the face sets (decision 0149), over the
  syntax highlighter's colours and the ranges' (R62): its foreground, its italic and bold,
  and its background filled behind the text as R50 fills a range's. A face that sets only
  a background, italic or bold (the core's `match`) is drawn so. Any other value leaves the
  text as it would be.
- **R50** A range whose face is in the table MUST draw its text in the face's foreground,
  italic and bold as R62 merges them; a range whose face has a background MUST fill that
  background behind its text on each row, at least one pixel wide. The `face` property's
  backgrounds are filled after (over) the ranges'.
- **R51** The renderer MUST draw with the table `Editor::face_table` returns, given it each
  frame (a table that is the same `Arc` changes nothing); before it is given one it draws
  `FaceTable::core` of its theme with the italic of constructs on.

### Mode-line segments

- **R52** `define_mode_line_segment(segment)` MUST remove any segment of the same name the
  current owner defined and append `segment` with the current owner. When another owner
  (the core, or another package) defined the name, it MUST change nothing and log
  `P may not define mode-line segment NAME: Q defined it` in `*Messages*` (P the current
  owner, `the core` for none; Q likewise, `the core defined it` for the core), as faces
  keep other owners' definitions (R3).
- **R53** Disabling a package MUST remove every segment it owns.
- **R54** `mode_line_segments(buffer)` MUST order the defined segments by (place `Right`
  after `Left`, then `order` ascending), equal keys keeping the order of definition; call
  each one's function for `buffer`; and return each piece whose text is not empty, with the
  segment's name, place, priority and the piece's index in the function's whole result
  (empty pieces counted).
- **R55** The core MUST define these segments (name, place, order, priority: what it
  shows; click):
  - `safety` Left −10, 200: `safe mode` in face `mode-line-warning` (click
    `session-restore`) while in safe mode, then `saving paused` in `mode-line-error`
    (`resume-automatic-saving`) while automatic saving is paused (`core/src/session.rs`).
  - `file-state` Right 5, 100: `deleted` in `mode-line-error` (`save-buffer`) when the
    buffer's file is gone, `changed on disk` in `mode-line-warning` (`revert-buffer`) when
    it changed on disk (`core/src/auto_revert.rs`).

  and these, all `Right`:
  - `terminal-link` 10, 40: `connecting` or `disconnected` while a remote terminal's link
    is not up; `terminal-reconnect`.
  - `terminal-exit` 20, 40: `exit N` for a terminal's last nonzero exit code while no
    command runs; no click.
  - `history-marks` 30, 40: on a page, `‹` when it can go back and `›` when it can go
    forward, in that order; no click.
  - `zoom` 50, 40: a page's zoom `N%` when not 100, and a PDF's zoom text; `web-zoom-reset`.
  - `blocker` 60, 40: the content blocker's state for the buffer; `blocker-status`.
  - `web-profile` 70, 40: the page's profile unless it is the default; `web-switch-profile`.
  - `web-extensions` 80, 40: on a page, for each extension with a non-empty badge (newlines
    as `⏎`), the first word of its name cut to 10 characters, a space, the badge;
    `web-extension-popup`.
  - `input-method` 100, 40: the buffer's input method's title; `toggle-input-method`.
  - `line-endings` 110, 40: `CRLF` when the buffer's line endings are CRLF.
  - `minor-modes` 120, 40: not on pages; `Wrap` (click `visual-line-mode`) when
    visual-line-mode is on and has a lighter, `Fill` (`auto-fill-mode`) likewise for
    auto-fill-mode, then each other lighter (newlines as `⏎`, `describe-mode`), then `…`
    (`describe-mode`) when some are hidden.
  - `project` 150, 30: the buffer's project's name; `project-switch`.
- **R56** A piece MUST be drawn as one `segment` element holding an icon element (class
  `SHAPE plain`, or `hidden` without an icon) and a `span` with the piece's text, newlines
  drawn as `⏎`; the span's `style` MUST be, for a piece whose face is in the face table,
  the declarations its face sets, `; `-separated, in this order: `color: #rrggbb`,
  `background-color: #rrggbb`, `font-style: italic`, `font-weight: bold`; and absent when
  it sets none or the piece has no face in the table. `Left` pieces go in the `segments`
  element after the remote host; `Right` pieces in the `misc` element of `right`, after the
  job's text and before caffeinate's part; a container with no pieces has class `hidden`.
- **R57** Fitting a mode line to a window `columns` cells wide (0: width unknown, no
  fitting) MUST, while the estimated width exceeds `columns + 0.5`, take the next step in
  ascending priority, a core part's step before the segments of the same priority: 5 the
  directory shortened (each directory before the last cut to its first character, two for
  a hidden one: `engine/src/view` to `e/s/view`), 10 the directory, 40 caffeinate's part, 50 the job's text, 70 the workspace, 80
  the matches, 90 the remote host, 100 the running command, 120 the position's second half,
  130 the lock; and for each distinct segment priority P, every piece of priority P
  shortened at once (as a path, then cut to 12 characters with `…`: a branch
  `feature/mode-line-shortening` to `f/mode-line…`), then every piece of priority P at
  once. Then the name is cut with `…`, and the remaining last steps apply. The breadcrumbs
  are fitted before these steps, in at most `max(columns / 3, 40)` cells and the room left.
  The mode is never removed.

### Clicks on the mode line

- **R58** While a prompt is open in the minibuffer, a click on the window's interface MUST
  run nothing, and no part has `hover`.
- **R59** A click on piece `index` of segment `name` in the mode line of a window showing
  `buffer` MUST call the segment's function for `buffer` again and run the command (and
  prefix argument) of the piece at `index` of its result; nothing when the segment is not
  defined, there is no such piece, or the piece has no command.
- **R60** A click on a part the core draws MUST run the first answer of the `ModeLineClick`
  providers for (`buffer`, the part's name: `state`, `workspace`, `bar`, `name`,
  `dir`, `host`, `running`, `waiting`, `matches`, `position`, `crumb`, `job`, `awake`,
  `mode`), else: state block, toggling (in a terminal `terminal-insert` from normal, else
  `terminal-normal-state`; on a page `web-insert` / `web-normal`; else `evil-insert` /
  `evil-normal-state`; nothing without an evil state); workspace `workspace-switch`; name
  `switch-to-buffer`; bar `web-page-info`; dir `find-file`; waiting
  `terminal-insert`; matches `search-next`; position `pdf-goto-page` in a PDF, else
  `goto-line`; crumb `i` (0 the outermost) `breadcrumb-jump` with prefix `i + 1`; awake
  `caffeinate-status` with prefix 4; mode `describe-mode`; host, running and job nothing.
- **R61** A click's command MUST run through the session's command path with its prefix
  argument, as a key's would. The part under the pointer MUST have the attribute `hover`
  exactly when a click on it would run a command.

### Added rules

- **R62** The colours and styles of a line's text MUST be laid in this order, each over
  the last: the syntax highlighter's spans, then the ranges' faces in their order, then the
  `face` property's. A face's foreground, when it has one, replaces the colour under it
  (text no span covers is in the window's text colour); a face with none keeps that
  colour. Its italic and bold are added to those under it: a face cannot make italic text
  upright. A face that sets no foreground, italic or bold changes no text colour.
- **R63** In `defface`, `:weight`, `:slant` and `:inherit` are taken from an every-theme
  clause; else, when only a light or only a dark clause gives the attribute, or both give
  the same value, that value (for both kinds of theme, as R17 does for a colour); when a
  light and a dark clause give different values, the attribute is unset.
- **R64** `describe-theme` with a string argument naming a theme (R29) MUST show in
  `*Help*`: `Theme: NAME`, an empty line, the doc, an empty line, `A dark|light theme,
  built in.` or `A K theme, read from PATH.`, an empty line, `Colours:` and a line per
  colour of `COLOR_NAMES` in order (two spaces, the name padded, two spaces, `#rrggbb`),
  an empty line, `Syntax faces:` and a line per syntax face in `Face::ALL` order, `.`
  written `-` (`#rrggbb`, then ` italic`, ` bold` where set). A string that names no theme
  MUST fail with `No theme named N; M-x load-theme lists them`; another value with
  `describe-theme takes a theme's name, not V`. With no argument it MUST read a theme:
  prompt `Describe theme: `, candidates `Editor::themes` in order, kept in that order,
  category `theme`, a match required, then run itself with the name read.

### Hardening (2026-11-21)

Guarded packages' faces:

- **R65** A guarded package's `defface` MUST be refused (`P may not define face NAME: edom
  defines it`, or `: the package Q defines it`) when NAME is the name of a core face (R2)
  or of a face a native package has in force. R21's check of other owners covers only the
  faces the runtime registered; this one covers the rest, so a guarded package cannot
  redraw `keyword`, `match`, `mode-line-error` or `agda-keyword` (Lisp faces resolve last,
  R5, so without it such a face would win everywhere).
- **R66** For a guarded package, R21's contrast check MUST also be made on the face as it
  resolves (R8 to R10) in every built-in theme, inheritance included, with colours given
  by theme colour name or syntax face name taken as that theme's: the foreground (else the
  theme's `foreground`) MUST have contrast of at least 3 on the background (else the
  theme's `background`), or the face is refused with `P may not define face NAME: its text
  is too close to its background in the theme T`. So `:foreground "background"`,
  `"margin"` or `"selection"` with no background, and a background of `"foreground"`, are
  refused.
- **R67** The runtime's contrast (`lisp/runtime/api.rkt`, `contrast`) and the core's
  (`edom_core::contrast`) MUST give the same ratio for every pair of `0xRRGGBB` colours:
  WCAG 2's, channels linearised with the cutoff 0.04045, weights 0.2126, 0.7152, 0.0722
  (regression: 03225edd, where the runtime used 0.03928).
- **R68** The core MUST bound `define-face` itself, whatever the runtime checked
  (trust boundary 2 of `docs/threat-model.md`): refuse with `BAD_INPUT` a name longer than
  128 bytes, a doc longer than 4096 bytes, an `inherit` that is not a name by R1, and a new
  name when 4,096 Lisp faces are in force (`NAME: edom keeps at most 4096 Lisp faces`); the
  registry is unchanged by a refusal.
- **R69** When a Lisp package is disabled, the faces it defined MUST stop being in force
  (as its major modes stop being usable, `spec/engine/syntax.md#R34`), and an earlier
  definition of the name is in force again (as R6 for native packages).

Resolution and colours:

- **R70** Resolving one face MUST take at most 16 inheritance steps (R9) and resolving the
  table at most `F × 17` definition lookups for `F` definitions in force, whatever the
  inheritance graph (cycles included); an `inherit` naming no face contributes nothing.
  The result of a cycle is the same on every resolve.
- **R71** `#rrggbb` (exactly `#` and six ASCII hex digits, either case, nothing before or
  after) MUST be the only written colour: theme files (R23), `define-face` (R20) and the
  runtime's guard (`hex-color`) accept exactly that set. `#rgb`, `#rrggbbaa`, colour names
  (`"red"`) and white space around a colour are not colours; in `define-face` a string that
  is not a colour is a theme colour or syntax face name or refused (R20).

Theme files:

- **R72** Reading an owner's theme file (R28) MUST read only a regular file (a symbolic
  link is followed; a directory, FIFO, socket or device is left out with `Theme PATH: not a
  file; not loaded`), MUST read at most 256 KiB + 1 byte of it, and a file found longer
  then MUST be left out as larger (R28's message), whatever its size said before the read.
  Reading MUST NOT block on a file that never ends.
- **R73** A theme file nested deeper than 128 lists MUST be refused with `at byte N:
  MSG` (the wire reader's depth limit, `protocol/src/sexp.rs` `MAX_DEPTH`), never by
  exhausting the stack.
- **R74** In `at byte N: MSG` (R23), N MUST be the byte offset (bytes, UTF-8, 0-based) in
  the file as read, comments and leading white space included.
- **R75** A theme named `auto`, `light` or `dark` MUST be refused (`"N" is reserved: auto,
  light and dark name the theme chosen by the system's appearance`, R32 and R37): `theme` and `load-theme` give those
  names their own meaning, so such a theme could not be chosen by name.
- **R76** A theme file that is not valid UTF-8 MUST be left out with `Theme PATH:
  IO-ERROR` (the read's own error) and the next file read.

Drawing faces:

- **R77** A line of more than `edom_core::wrap::LONG_ROWS` (4,096) characters MUST be
  drawn, in a window that wraps or not, in the window's text colour: no syntax colour,
  no range's or `face` property's foreground, italic, bold or background (EN-0020,
  EN-0023; R49 and R50 do not apply to it).
- **R78** Every background a face fills (R49, R50) MUST be drawn under every glyph of its
  row, colour glyphs (emoji, drawn from the atlas or by vello) included: a face background
  never hides text (regression class of "emoji hidden under selections", fixed in
  ad92f860 for the selection).

Mode-line text from outside edom's code:

- **R79** An extension's badge (R55 `web-extensions`) MUST be shown as
  `unicode::shown_name(badge, 16)`: format characters (SEC-0087's set) removed, control
  characters as spaces, at most 16 characters then `…`; the extension's name's first word
  is cleaned the same way before it is cut to 10 characters. A badge that is empty after
  cleaning is not shown. The core keeps at most one badge per (extension, profile), each at
  most 1,024 characters as received (longer: cut there).
- **R80** `mode_line_segments` MUST hand the renderer each piece's text with format
  characters (SEC-0087's set) removed and control characters other than newline as spaces
  (newline is drawn `⏎`, R56), whoever defined the segment; a piece empty after this is
  not shown (R54).
- **R81** The `project` segment's text MUST be the project's name cleaned as R80 says and
  cut to 64 characters then `…`: a directory's name is chosen by whoever made the
  directory (a cloned repository's nested project).

The session:

- **R82** On restore, a `theme`, `theme-light` or `theme-dark` entry whose value is not a
  string MUST be taken as missing, and one whose string names no theme MUST be passed over
  (R46); neither fails the restore of the rest of the session.

Second pass (2026-11-21):

- **R83** A theme's `css` (R47) MUST NOT hide, cover or make unreadable the parts of the
  chrome that report safety: the `safety` and `file-state` segments (R55), a page's "not
  secure" and the running command on the mode line, the echo line, and a secret prompt's
  bullets. The chrome MUST draw these with declarations a theme's sheet cannot override
  (a sheet after the theme's, or the user-agent origin with `!important`) for at least
  `display`, `visibility`, `opacity`, `color`, `font-size` and the box's size. A theme
  file is the owner's, but it is the kind of file one downloads and drops into `themes/`.
- **R84** A theme's `css` MUST NOT make edom read or fetch anything: an `@import` rule or a
  `url()` in it loads nothing (the style engine has no stylesheet or image loader for the
  chrome), so a theme cannot reach the network or a file.
- **R85** `Editor::face_table` MUST cost, when nothing changed (R12), time independent of
  the number of Lisp faces and of packages: whether a Lisp face's package is disabled
  MUST be kept by a generation that enabling or disabling a Lisp package bumps, not worked
  out for every face at every call. It is called at least twice per frame
  (`spec/engine/rendering#R51`, the view's colours) and by every `faces()`.
- **R86** A change of the face table MUST make a new frame without a key: it is in the
  frame's fingerprint as `spec/engine/rendering#R87` says.

- **R87** A built-in theme taken from a palette published under a licence that asks for its
  notice (`dracula`, `challenger-deep`: MIT) MUST have that notice, the copyright line and
  the licence text, in what edom ships (`THIRD-PARTY-LICENSES` or `NOTICE`), as every other
  part under such a licence has; the theme file's comment, which the app's bundle does not
  show, is not enough.
- **R88** A buffer's place is not on the mode line. After `next-buffer`,
  `previous-buffer`, `workspace-next-buffer` or `workspace-previous-buffer` ends (the
  owner's s-j and s-k), the rows a prompt's candidates take
  (above the echo line, as `SPC b b`'s list) MUST list the buffers they step through in the
  frame's workspace for `ROW_SHOWN` (0.8 s) while no prompt is open: each by its name, with
  its place `N/M`, its mode and whether it waits beside it, the one shown drawn as the
  selected candidate. After `workspace-left`, `workspace-right`, `workspace-new` or
  `workspace-new-left` (s-h, s-l, s-H, s-L) the workspaces MUST be shown
  instead, as the setting `workspace-preview` says: `row` (the default), side by side in
  one row above the echo line, in the order s-h and s-l move along, each by its name or
  number, the current one marked, at most 9 with `…` for the rest at either end; `list`,
  in the candidates' rows, each by its name or number, with its number and how many buffers
  it has, the current one selected; `strip`, not then, since the workspaces are always side
  by side in a row at the top of the frame, above the windows (beside the window's buttons
  where those are over the frame), unless the frame is under four such rows high; `none`,
  not at all. No other command brings the list up (moving between windows, `gd`). As many
  rows as the candidates may take are shown, scrolled to keep the current one in view.
- **R89** Three settings say where lists are drawn, each `bottom` by default: below the
  windows, which make room for them. With any other value the windows and their mode lines
  MUST keep the rectangles they have with nothing listed, and the list is drawn over them,
  no lower than the last mode line's top edge; a click on it is the list's.
  `prompt-placement`: `above` puts a prompt's candidates on that edge, the input staying in
  the echo line; `center`, `top` and `side` put the input and, under it, the candidates in
  one box in the middle or at the top edge, 100 cells wide or as wide as its rows need (at
  most 90 % of the frame; it does not get narrower while the prompt is open), or over the
  right half of the windows and as tall as they allow. Wherever the candidates are, when
  they and their annotations do not fit side by side each column is cut with `…`, and the
  annotations keep two fifths of the width or what they need if that is less. The box of `center` keeps
  its top edge as the matches change while there is room under it. `preview-placement`:
  `above`, `center` or `top`, for what R88 shows for a moment. `which-key-placement`:
  `above`. A page of the system's web view and a PDF, which are above all the engine draws,
  MUST have a hole where a list is drawn over them (`WebSurface::over`), so that the list is
  in the same place over every buffer; a click in the hole is the list's.

## 5. State and persistence

In memory: the definitions of R2 with their owners, the Lisp faces, a generation counter and
a cache of one resolved table; the owner's themes, the themes directory, the system's
appearance, the preview (prompt serial, name), the italic of constructs, whether an init file
chose the theme; the three settings (in the settings registry); the defined segments with
their owners; a cache of the current workspace's buffers keyed by the tree's change
sequence. Nothing of faces or segments is written to disk.

**Theme file** (UTF-8; `;` to end of line is a comment outside strings):

```
file      = "(" "theme" STRING entry* ")"
entry     = "(" "kind" ("dark" | "light") ")"
          | "(" "doc" STRING ")"
          | "(" "colors" ("(" COLOR-NAME HEX ")")* ")"
          | "(" "faces" ("(" FACE-NAME HEX ("italic" | "bold")* ")")* ")"
          | "(" "terminal" HEX{16} ")"
          | "(" "cursor-glow" ("#t" | "#f") ")"
          | "(" "spell-underline" ("wave" | "line" | "dots") ")"
          | "(" "css" STRING ")"
HEX       = STRING of the form "#" hex{6}
COLOR-NAME = one of COLOR_NAMES (section 2)
FACE-NAME = a syntax face's name with "." written "-"
```

STRING is the wire syntax's string (`docs/reference/protocol.md`). Terminal colours are black,
red, green, yellow, blue, magenta, cyan, white, then the bright ones.

**Session entries** (in the session file's top-level list, each only when it applies,
R46): `(theme "NAME")`, `(theme-light "NAME")`, `(theme-dark "NAME")`. A missing entry
means `auto`, `edom-light`, `edom-dark`; a name that is no longer a theme is passed over
(R46).

An unreadable theme file is left out and said (R28); an unreadable themes directory gives no
owner's themes.

## 6. Errors

All are `BAD_INPUT` failures of the command or call unless said.

| When | Message |
|---|---|
| Face name invalid (R1) | `"NAME" is not a face's name (letters, digits, -, _, / and .)` |
| `define-face` colour (R20) | `NAME: foreground "V" is neither #rrggbb nor a theme's colour` (or `background`); `NAME: foreground takes one colour, or one for light and one for dark` |
| `describe-face` (R13) | `No face NAME`; `describe-face takes a face's name, not V` |
| `describe-theme` (R64) | `No theme named N; M-x load-theme lists them`; `describe-theme takes a theme's name, not V` |
| A segment's name another owner defined (R52), logged | `P may not define mode-line segment NAME: Q defined it` |
| `defface` in the runtime (R16 to R18) | Racket argument errors naming `defface`; `FACE: edom does not draw KEY (...)` |
| Guarded package's face (R21) | `P may not define face NAME: WHY` |
| `theme` (R32) | `No theme named N; M-x load-theme lists them` |
| `auto-themes` (R33) | `auto-themes takes a light theme and a dark theme`; `No theme named N`; `N is a light theme, not a dark one` |
| `theme-cycle` (R34) | `No theme named N`; `The cycle needs a theme`; `theme names are strings, not V`; `The theme cycle is empty` |
| `load-theme` (R38) | `load-theme takes a name, not V` |
| `set-auto-themes` (R43) | `set-auto-themes takes a light theme and a dark theme` |
| `toggle-italic-constructs` (R44) | `toggle-italic-constructs takes #t or #f, not V` |
| Theme file refused (R23), as `ThemeError` | `at byte N: MSG`; `a theme is a list: (theme "name" ...)`; `a theme file starts with (theme "name" ...)`; `the theme has no name: (theme "name" ...)`; `"N" is not a theme name: lower-case letters, digits and -`; `X is not a (key value) entry`; `X does not start with a key`; `KEY takes one value: X`; `kind is dark or light`; `doc is a string`; `no colour named N; the colours are ...`; `N: V is not a colour (#rrggbb)`; `X is not (name "#rrggbb")`; `X: a colour's name is a symbol`; `X is not (face "#rrggbb" italic bold)`; `X: a face's name is a symbol`; `no face named N; the faces are ...`; `N: F is not italic or bold`; `terminal takes sixteen colours, not N`; `V is not a colour (#rrggbb)`; `cursor-glow is #t or #f`; `spell-underline is wave, line or dots`; `css is a string`; `css is longer than 64 KiB`; `no entry K; a theme has kind, doc, colors, faces, terminal, cursor-glow, spell-underline and css`; `the theme says no kind: (kind dark) or (kind light)`; `the theme has no background` (`foreground`, `cursor`) |
| Owner's theme file (R28), as messages | `Theme PATH is larger than 256 KiB; not loaded`; `Theme PATH: IO-ERROR`; `Theme PATH not loaded: ERROR`; `Theme PATH: another file already names N; not loaded`; `Theme N has text under 4.5:1 contrast: P1; P2` |
| Owner's theme file not a file (R72), as a message | `Theme PATH: not a file; not loaded` |
| Reserved theme name (R75), as `ThemeError` | `"N" is reserved: auto, light and dark name the theme chosen by the system's appearance` |
| Guarded face on a core or native face's name (R65) | `P may not define face NAME: edom defines it`; `P may not define face NAME: the package Q defines it` |
| Guarded face unreadable in a built-in theme (R66) | `P may not define face NAME: its text is too close to its background in the theme T` |
| `define-face` past the core's bounds (R68) | `BAD_INPUT`: name over 128 bytes, doc over 4096 bytes, `inherit` not a face's name (R1's message), `NAME: edom keeps at most 4096 Lisp faces` |

## 7. Security

Faces, themes and segments act as the editor. Untrusted input reaching this part:

- **Guarded packages' faces** (Lisp runtime): bounded and checked by R21 so that a guarded
  package cannot restyle text it did not draw or hide text in the background's colour.
  Native (compiled-in) packages and the owner are trusted and unchecked.
- **The owner's theme files**: read only, at most 256 files of at most 256 KiB each, a
  `css` of at most 64 KiB, names of at most 40 bytes; a bad file is refused with a message
  and never aborts the read (R28). A theme's `css` applies to the window's own elements
  only, after `ui.css`.
- **Segment functions** run on the editor thread every frame: by contract they read what
  their feature keeps and do no I/O and run no program (`Ed::define_mode_line_segment`'s
  documentation). Only compiled-in packages can define segments; the control Lisp cannot
  (decision 0150, not done).
- Segment and badge text from pages (an extension's badge) is shown as text, newlines
  replaced; nothing in it is interpreted.

Attackers of `docs/threat-model.md` that reach this part, and what each cannot do:

- **A hostile guarded package** (Lisp or Elisp): cannot redefine a face the core, a native
  package, the owner or another package defined (R21, R65); cannot define a face that is
  unreadable on light or dark backgrounds or in any built-in theme, by `#rrggbb`, by theme
  colour name or by inheritance (R21, R66); cannot define more than 512 faces, nor names
  over 128 characters or docs over 4096 (R21, again in the core by R68); its faces go with
  it when it is disabled (R69); it cannot define a mode-line segment (decision 0150) nor set
  `theme`, `auto-themes` or `theme-cycle` (core settings, `spec/security/principals.md#R17`
  step 4).
- **A web extension**: reaches the mode line only through its badge and name, which are
  cleaned and bounded (R79, R80); a click on its piece runs `web-extension-popup`, never a
  command it names.
- **A web page**: reaches this part only through R48's sheet, which it cannot change, and
  through `history-marks`, `zoom` and `web-profile`, whose text edom makes.
- **A malicious repository or file**: reaches the mode line through the project's
  directory name (R80, R81) and breadcrumbs (`spec/engine/syntax.md`); its contents' faces
  come from the syntax faces and the faces packages set (the `face` property is set by
  code; no file's text names a face that is then drawn).
- **A malicious font file**: not read by this part (faces carry no font, family or size).
- **Another local process** (out of scope, `docs/threat-model.md`): could write the themes
  directory; even so a theme file cannot block or exhaust the editor (R72, R73) and its
  `css` is at most 64 KiB and applies to the window's own elements only.

## 8. Performance

- `Editor::face_table` is asked each frame; it MUST cost a comparison when nothing changed
  (R12). Unmeasured; no bench.
- `mode_line_segments` runs every segment function each frame for each window's mode line;
  the functions MUST NOT do I/O (section 7). Unmeasured.
- The mode line's elements are built once per window; a frame that changes nothing in it
  restyles nothing, and only clock-driven parts (a running command's time, the shimmer,
  caffeinate's minute) ask for a later frame:
  `engine/src/view/tests/mode_line.rs::only_a_clock_driven_part_asks_for_a_frame`.
- `buffer_place_in` lists a workspace's buffers again only after the tree has
  changed. Unmeasured.
- Resolving the table after a change costs at most `F × 17` lookups (R70); it runs on the
  editor thread at the first frame after the change. Unmeasured.
- Reading the themes directory (at most 256 files of at most 256 KiB, R28, R72) runs on
  the editor thread at start and on `theme-reload` only, never in a frame. Unmeasured.
- Per frame, the mode line's text costs at most the sum of its pieces' lengths, each
  bounded where it comes from outside edom's code (R79, R81). Unmeasured.

## 9. Conformance

| Rule | Test |
|---|---|
| R1 | `core/src/faces.rs::tests::a_face_name_is_letters_digits_and_a_few_marks` |
| R2 | `engine/src/leaf.rs::tests::faces_take_their_shades_from_the_theme` (some core faces' colours); order unchecked |
| R3 | `core/src/faces.rs::tests::a_later_definition_wins_and_is_listed_where_the_first_was` (same-owner replacement); other owners kept unchecked |
| R4 | `lisp/control/tests/control-test.rkt` "defface sends a face with its colours for light and dark themes" (runtime side); core side unchecked |
| R5 | `core/src/faces.rs::tests::a_later_definition_wins_and_is_listed_where_the_first_was` |
| R6 | edom-agda's the_faces_come_and_go_with_the_package (removal; restoring an earlier definition unchecked) |
| R7 | `tests/integration/tests/lisp_library.rs::defface_defines_a_face_drawn_in_the_themes_colours` |
| R8 | `engine/src/leaf.rs::tests::comments_and_keywords_are_italic_with_italic_constructs` |
| R9 | `core/src/faces.rs::tests::inheritance_takes_what_a_face_does_not_set`; edom-agda's agdas_aspects_take_the_syntax_colours_and_problems_a_background |
| R10 | `core/src/faces.rs::tests::colours_are_the_themes_and_tints_keep_text_readable` |
| R11 | `core/src/faces.rs::tests::a_tint_takes_as_much_hue_as_keeps_its_text_readable`; `::colours_are_the_themes_and_tints_keep_text_readable`, edom-agda's agdas_aspects_take_the_syntax_colours_and_problems_a_background (both at `TINT_CONTRAST`) |
| R12 | `core/src/faces.rs::tests::a_later_definition_wins_and_is_listed_where_the_first_was` (same `Arc` while unchanged, a new one after a definition) |
| R13 | `core/tests/faces_and_chars.rs::describe_face_reads_a_face_and_says_how_the_theme_draws_it`; edom-marginalia's faces_show_their_colours_and_doc |
| R14 | `core/tests/faces_and_chars.rs::a_faces_colours_are_said_in_words` |
| R15 | `core/tests/faces_and_chars.rs::list_faces_display_draws_a_sample_in_each_face` |
| R16 | `lisp/control/tests/control-test.rkt` "defface sends a face ..." (refuses `:underline`, a non-string colour) |
| R17 | same (a light and a dark colour; one colour) |
| R18 | same (`:weight bold`, `:slant italic`, `:inherit font-lock-keyword-face`); "defface maps Emacs's font-lock faces and reads flags under a display" |
| R19 | same; `tests/integration/tests/lisp_library.rs::defface_defines_a_face_drawn_in_the_themes_colours` |
| R20 | `tests/integration/tests/lisp_library.rs::defface_defines_a_face_drawn_in_the_themes_colours` (a theme colour name); refusals unchecked |
| R21 | `lisp/runtime/tests/face-guard-test.rkt::"a guarded package defines its own faces and not others'"`, `::"a guarded package's colours must stand out from the background"`, `::"a guarded package's faces are bounded"` (the 512 limit) |
| R22 | `core/src/theme/tests.rs::every_built_in_theme_reads_and_has_aa_contrast` |
| R23 | `core/src/theme/spec.rs::tests::bad_files_are_refused_with_a_reason`, `::every_entry_is_read`; the 40-byte name limit, the 64 KiB css limit and later-entry-wins unchecked |
| R24 | `core/src/theme/spec.rs::tests::a_small_file_is_completed` (cursor-text, match), `::line_numbers_are_derived_quiet_and_read_when_named`; the other derivations unchecked |
| R25 | `core/src/theme/spec.rs::tests::a_small_file_is_completed` |
| R26 | `core/src/theme/spec.rs::tests::low_contrast_is_found`, `::contrast_is_wcags`, `::line_numbers_are_derived_quiet_and_read_when_named` |
| R27 | `core/src/theme/tests.rs::every_built_in_theme_reads_and_has_aa_contrast`; `engine/src/view/tests/theme.rs::every_text_face_of_every_built_in_theme_has_aa_contrast`, `::line_numbers_of_every_built_in_theme_read_and_recede` |
| R28 | `core/src/theme/tests.rs::the_owners_themes_are_read_and_bad_ones_refused` (bad file, low contrast, non-theme file); size limit, 256-file limit and duplicate names unchecked |
| R29 | unchecked (replacement of a built-in) |
| R30 | `core/src/theme/spec.rs::tests::every_entry_is_read` (a `;` in the doc), `::a_small_file_is_completed` (a comment line) |
| R31 | `core/src/theme/tests.rs::the_owners_themes_are_read_and_bad_ones_refused` |
| R32 | `core/src/theme/tests.rs::the_theme_follows_the_system_until_one_is_chosen` (unknown name fails, choice unchanged), `::auto_follows_with_the_light_and_dark_theme_used_last` |
| R33 | `core/src/theme/tests.rs::auto_follows_with_the_light_and_dark_theme_used_last` (wrong kind) |
| R34 | `core/src/theme/tests.rs::next_and_previous_go_round_the_cycle`; the distribution's setopt_in_the_init_file_sets_settings_that_reload_init_takes_back |
| R35 | `core/src/theme/tests.rs::the_theme_follows_the_system_until_one_is_chosen`, `::the_owners_themes_are_read_and_bad_ones_refused` (fallback) |
| R36 | `core/src/theme/tests.rs::the_theme_follows_the_system_until_one_is_chosen` |
| R37 | same (` Auto `, `light`) |
| R38 | `core/src/theme/tests.rs::the_picker_previews_and_c_g_puts_the_theme_back`, `::the_picker_keeps_the_theme_accepted`; `engine/tests/fonts.rs::the_engine_draws_the_theme_chosen_previewed_and_put_back` |
| R39 | `core/src/theme/tests.rs::the_theme_follows_the_system_until_one_is_chosen`, `::toggling_picks_the_other_appearance`, `::the_picker_keeps_the_theme_accepted` |
| R40 | `core/src/theme/tests.rs::toggling_picks_the_other_appearance` |
| R41 | `core/src/theme/tests.rs::next_and_previous_go_round_the_cycle` (empty cycle unchecked) |
| R42 | `core/src/theme/tests.rs::random_picks_another_theme_of_the_cycle` |
| R43 | `core/src/theme/tests.rs::auto_follows_with_the_light_and_dark_theme_used_last` |
| R44 | `core/src/theme/tests.rs::italic_constructs_toggle` |
| R45 | `shell/src/appearance.rs::tests::the_window_is_given_an_appearance_only_when_the_choice_changes`, `::the_system_appearance_reaches_the_editor_while_auto`; `engine/tests/theme.rs::a_buffer_in_the_dark_theme_is_light_text_on_a_dark_background` |
| R46 | `core/tests/session.rs::the_theme_chosen_is_kept_and_auto_is_left_out`; the init file's precedence unchecked |
| R47 | `engine/src/view/tests/theme.rs::a_themes_own_rules_follow_its_colours` |
| R48 | `engine/src/view/tests/theme.rs::the_light_theme_has_no_page_sheet`, `::every_text_face_of_every_built_in_theme_has_aa_contrast`; `engine/tests/theme.rs::a_page_without_a_stylesheet_takes_the_dark_theme_and_one_with_keeps_its_own` |
| R49 | `engine/src/leaf.rs::tests::the_face_property_shows_over_the_syntax_colours`, `::faces_take_their_shades_from_the_theme`, `::a_face_without_a_foreground_keeps_the_colour_under_it`, `::every_attribute_of_a_face_is_drawn` (the background's fill itself unchecked) |
| R50 | `engine/src/leaf.rs::tests::every_attribute_of_a_face_is_drawn` (what a range draws; the fill unchecked) |
| R51 | unchecked |
| R52 | `core/tests/packages.rs::a_package_cannot_take_a_segment_another_owner_defined` |
| R53 | edom-majutsu's the_vc_packages_can_be_disabled_and_the_mode_line_shows_no_branch; `core/tests/packages.rs::a_package_cannot_take_a_segment_another_owner_defined` |
| R54 | unchecked (order; index with empty pieces) |
| R55 | `engine/src/view/tests/mode_line.rs::the_input_method_is_on_the_mode_line_by_its_title`, `::a_terminal_shows_its_running_command_its_remote_host_and_its_last_failure`; `core/tests/auto_revert.rs::a_modified_buffer_is_kept_and_its_first_edit_asks` (`file-state`), `core/tests/data_safety.rs::saving_is_paused_until_the_owner_says_to_go_on` (`safety`); the others unchecked |
| R56 | edom-envrc's the_envrc_part_says_what_envrc_els_lighter_does (colour of a face); `engine/src/modeline.rs::tests::a_segment_is_drawn_in_every_attribute_of_its_face` (the style); element structure unchecked |
| R57 | `engine/src/view/tests/mode_line.rs::a_narrow_mode_line_drops_parts_in_order_and_keeps_its_right_end`, `::the_name_is_cut_last`, `::crumbs_that_do_not_fit_are_dropped_whole_from_the_left`, `engine/src/view/tests/mode_line.rs::the_directory_and_the_branch_are_shortened_before_they_go` |
| R58 | unchecked |
| R59 | `engine/src/engine/clicks.rs::tests::a_segment_runs_its_own_command` |
| R60 | `engine/src/engine/clicks.rs::tests::every_part_names_a_command_the_editor_has` |
| R61 | unchecked |
| R62 | `engine/src/leaf.rs::tests::a_face_without_a_foreground_keeps_the_colour_under_it`, `::every_attribute_of_a_face_is_drawn` |
| R63 | `lisp/control/tests/control-test.rkt` "defface maps Emacs's font-lock faces and reads flags under a display" |
| R64 | `core/tests/faces_and_chars.rs::describe_theme_reads_a_theme_and_lists_its_colours` |
| R65 | `core/src/faces.rs::tests::a_guarded_package_does_not_redefine_a_face_of_edoms_or_anothers` |
| R66 | `core/src/faces.rs::tests::a_guarded_face_by_theme_colour_or_inheritance_stays_readable`; the runtime's `lisp/runtime/tests/face-guard-test.rkt` checks only that a theme colour name passes |
| R67 | `core/src/theme/spec.rs::tests::the_contrast_is_wcag_2s_with_the_cutoff_0_04045`, `lisp/runtime/tests/face-guard-test.rkt::"the runtime's contrast is the core's"` (the same pairs and ratios) |
| R68 | `core/src/faces.rs::tests::the_core_bounds_a_lisp_face_whatever_the_runtime_checked` |
| R69 | `core/src/faces.rs::tests::a_disabled_lisp_packages_faces_are_not_in_force` |
| R70 | `core/src/faces.rs::tests::inheritance_takes_what_a_face_does_not_set` (a chain); a cycle unchecked |
| R71 | `core/src/theme/spec.rs::tests::bad_files_are_refused_with_a_reason` (`#fff` refused); `define-face` and the guard unchecked |
| R72 | `core/src/theme/tests.rs::only_a_regular_theme_file_is_read_and_at_most_256_kib_of_it` |
| R73 | `protocol/src/sexp.rs::tests::rejects_excessive_nesting` (the reader); through a theme file unchecked |
| R74 | `core/src/theme/spec.rs::tests::an_error_says_the_byte_of_the_file_after_comments_and_blanks` |
| R75 | `core/src/theme/spec.rs::tests::a_theme_may_not_be_named_auto_light_or_dark` |
| R76 | `core/src/theme/tests.rs::only_a_regular_theme_file_is_read_and_at_most_256_kib_of_it` |
| R77 | unchecked |
| R78 | `engine/tests/glyph_atlas.rs::a_colour_glyph_shows_over_a_selection` (the selection), `a_colour_glyph_shows_over_a_faces_background` (a face's background) |
| R79 | `core/tests/web_extensions.rs::a_badge_is_kept_bounded_and_shown_cleaned_and_cut` |
| R80 | `core/tests/packages.rs::a_segments_text_reaches_the_renderer_without_format_or_control_characters` |
| R81 | unchecked (the segment goes through `unicode::shown_name`, whose own test is `core/src/unicode.rs::shown_name_tests::a_title_loses_what_disguises_it_and_is_cut`) |
| R82 | unchecked (`core/tests/session.rs::the_theme_chosen_is_kept_and_auto_is_left_out` round-trips good entries only) |
| R83 | unchecked |
| R84 | unchecked (believed to hold: `style/src/glue.rs:856` builds the sheet with no loader) |
| R85 | unchecked |
| R86 | `engine/src/engine.rs::tests::ranges_and_faces_that_change_without_a_key_change_the_fingerprint` (a definition; a package disabled bumps the same generation, unchecked by a test) |
| R87 | untested (D26 resolved; no check reads the notices) |
| R88 | `engine/src/view/tests/mode_line.rs::the_place_is_counted_in_the_windows_own_workspace`, `engine/src/view.rs::the_list_shows_for_a_moment_after_s_j_or_s_h` |
| R89 | `engine/src/view/tests/prompt.rs::a_prompt_over_the_windows_leaves_them_in_place`, `engine/src/view/tests/prompt.rs::a_prompts_box_grows_to_its_rows_and_cuts_what_does_not_fit`, `engine/src/view/tests/prompt.rs::the_workspaces_are_shown_over_the_windows_or_always_at_the_top`, `engine/src/view/tests/prompt.rs::the_which_key_panel_is_shown_over_the_windows`, `engine/src/boxes/tests.rs::a_box_after_an_empty_text_is_drawn_in_its_own_place`, `webview/src/holes.rs::the_parts_cover_all_but_the_holes_once` |

Unchecked rules: R29, R51, R54, R58, R61, R65, R66, R77, R81, R82, R83 to R86, and the parts named
above of R2, R3, R4, R6, R20, R23, R24, R28, R41, R46, R49, R50, R55, R56, R66, R70, R71,
R73.

### Tests to tag

None: every test the table cites carries its `spec:` comment.

## 10. Divergences

- **D6** In `defface`, a colour given under only one display condition applies to both
  kinds of theme (R17), where Emacs leaves the other kind unset. Following Emacs needs a
  way to say "no colour on light themes" in protocol 18's `define-face` (one string means
  both kinds, R20). Owner decision.
- **D10** `define-face` now carries the Lisp package (`package`, as `define-derived-mode`
  does) and `describe-face` names it (`Defined by the Lisp package SOURCE.`), but
  `FaceInfo::package` is still `Option<&'static str>` and `None` for every Lisp face:
  changing its type is a change to the package API (`PACKAGE_API_VERSION`), left for the
  next API version. The runtime sends the package that is running when the face is
  defined; a face sent again later (a reconnect) goes without one.
- **D12** Resolved (leftovers): the host checks a guarded package's `define-face` in the
  core whatever the runtime checked (`Editor::guarded_face_problem`): a face edom or a
  native package has, or another Lisp package's or the owner's, is refused;
  `core/src/faces.rs::tests::a_guarded_package_does_not_redefine_a_face_of_edoms_or_anothers`.
- **D13** Resolved (leftovers): the same check resolves the face in every built-in
  theme, inheritance and theme colours by name included, and refuses one whose text has
  contrast under 3 on its background; `core/src/faces.rs::tests::a_guarded_face_by_theme_colour_or_inheritance_stays_readable`.

Found by the second hardening pass (2026-11-21):

- **D23** R83 is not done. `engine/src/view.rs:352` appends the theme's `css` after the
  colours, in the same author origin as `ui.css` (`:602`, `:921`), so a theme's
  `.segment { display: none }` (or a colour equal to the mode line's) hides `safe mode`,
  `saving paused`, `deleted`, `changed on disk` and a page's "not secure", and a rule on the
  echo line hides prompts and messages. Nothing in `ui.css` is out of its reach.
- **D24** Resolved (third round, 2026-11-22), unchecked by a timing test: the hidden Lisp faces are kept per definitions' generation (`Faces::hidden`), which enabling, disabling, declaring or forgetting a Lisp package bumps (`lisp_packages_changed`). As found: R85 is not done. `Editor::face_table` (`core/src/faces.rs:650`) works out
  `hidden_lisp_faces` (`:613`) at every call: for each Lisp face (up to 4,096, R68),
  `disabled_lisp_package_of` scans every Lisp package (`core/src/package/lisp.rs:151`),
  and `FaceKey::same` compares the resulting vector. It is called per frame from
  `engine/src/engine.rs:1263` and `engine/src/view.rs:2476`, so a frame costs
  O(Lisp faces x Lisp packages) string comparisons although nothing changed. On a change,
  `Faces::all` (`:515`) filters with `hidden.contains(i)`, O(Lisp faces x hidden).
- **D25** Resolved in part (third round, 2026-11-22): the face table's generation is in the fingerprint, and a Lisp package enabled or disabled bumps it (D24). As found: R86 is not done: the face table is not in the fingerprint
  (`spec/engine/rendering.md`'s R87 divergence, `engine/src/engine.rs:1654`).

### Seventh pass (2026-11-24)

- **D26 (R87; low, licensing).** Resolved (2026-11-24, commit 7a1fb0fe; checked in the eighth pass): `NOTICE` names both palettes with their copyright lines, `licenses/dracula-theme.txt` and `licenses/challenger-deep-theme.txt` hold the MIT texts, and `scripts/third-party-licenses.sh` appends them to `THIRD-PARTY-LICENSES`, which `scripts/make-app.sh:87` copies into the bundle. No test checks R87; `scripts/third-party-licenses.sh --check` only says the generated file is current. As found: `dracula` and `challenger-deep` say in their files'
  comments that they carry MIT-licensed palettes (`core/src/theme/builtin/dracula.theme:1`,
  `core/src/theme/builtin/challenger-deep.theme:1-2`), but neither `THIRD-PARTY-LICENSES`
  (generated from `Cargo.lock` and the libghostty build only) nor `NOTICE` names them or
  holds their copyright line and licence text. Whether a list of colours is the licensed
  work at all is unsure; the files call it so. Found by reading.

### Ninth pass (2026-11-24)

- **D27 (R65, R66, R68, R21; test does not cross the boundary).** R65, R66 and R68 are
  tested by unit tests that call `lisp_define_face` and `guarded_face_problem`
  (`core/src/faces.rs:620`) with the package named by the test; R21's tests are the
  runtime's own checks (`lisp/runtime/tests/face-guard-test.rkt`). A guarded package's
  face reaches the core as the Lisp host's `define-face`, whose principal
  `package_principal` works out from the package the runtime claims, else the sandbox's
  floor (`lisp-host/src/host.rs:2382-2410`, `:512-517`); when it finds none the face is
  checked as the owner's, that is, not at all. No test sends `define-face` from a guarded
  runtime through the host, so a fault in that attribution (the class of the eighth
  pass's `spec/security/principals.md` D23) would pass every test. Found by reading.
