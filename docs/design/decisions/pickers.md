# Decisions: pickers, projects and the first child process

Same format as `../decisions.md`. This is row 3 of `../../notes/porting.md`. The model is the project
owner's Emacs configuration (`search-and-completion.el`, `keybinds.el`): vertico and orderless
with consult's `project-find-file`, `consult-ripgrep`, `consult-line`, `consult-recent-file`,
`project-switch-project` and tabspaces' project workspace. The numbers quoted are in
`../measurements.md` under 2026-11-15, the pickers; they were taken on a busy machine.

## PICK-0001 One choke point for child processes; no capability check yet

- **Date:** 2026-11-15
- **Context:** Listing and searching a project is ripgrep's job, so the core runs a program
  for the first time. Processes are the first primitive missing in `porting.md` (terminals,
  version control, language servers), and invariant 4 wants every one of them behind a grant.
- **Decision:** `core/src/process.rs`, the sibling of `fs.rs` and `net.rs`.

  ```rust
  pub struct ProcessCommand { pub program: String, pub args: Vec<String>, pub dir: Option<PathBuf> }
  pub trait ProcessRunner: Send + Sync {
      fn spawn(&self, command: &ProcessCommand) -> Result<Child, ProcessError>;
  }
  pub struct Child { pub output: Box<dyn Read + Send>, pub handle: Arc<dyn ProcessHandle> }
  pub trait ProcessHandle: Send + Sync {
      fn kill(&self);          // returns at once; the output then ends
      fn wait(&self) -> Exit;  // blocks; Exit { code: Option<i32>, stderr: String }
  }
  pub enum ProcessErrorKind { NotFound, Denied, Failed }
  ```

  The editor holds a `ProcessAccess` and nothing else; `ProcessAccess::spawn` calls
  `ProcessAccess::check(command)` first. `Editor::set_process_runner` swaps the
  implementation. `RealProcesses` is `std::process`: no standard input, standard output piped
  to the reader, standard error read to the end by a small thread that keeps the first 64 KiB
  (a child must not stall on a full pipe), the editor's environment, the program looked up on
  the editor's `PATH`. `wait` polls `try_wait`, so that `kill` from another thread is never
  kept waiting for a lock. Dropping the last handle kills the child. `MemProcesses` plays
  scripted programs for tests: a function from the command line to what the program prints,
  in pieces, slowly or without ending, with a record of every start and kill.
- **Enforcement is not implemented.** `check` returns `Ok` for everything. What exists is the
  place to put it, and the `Denied` error that a refusal will be.
- **A child is outside the other choke points.** `rg` reads the files itself; nothing it
  touches passes `fs.rs`. The grant to run a program is the only gate there will be on what
  that program does.
- **Reading blocks, so it is done on worker threads.** The editor's thread only starts
  children (through a worker) and kills them.
- **What a general process primitive still needs:** writing to the child, an environment and
  per-project `PATH` (row 10 of `porting.md`: an app started from the Finder does not have
  the shell's `PATH`, so it may not find `rg` at all and falls back as in PICK-0004), a
  terminal, a way for the exit to reach the editor as an event, a principal for the check,
  and protocol messages so that Lisp can use it. None of that is here.
- **Alternatives:** `std::process::Command` called where it is needed (no place for the
  grant, no way to test without the program); the crates `ignore` and `grep`, which are
  ripgrep as a library (new dependencies, ruled out for this work, and they would not have
  brought the process primitive any closer).

## PICK-0002 Candidates are found and matched on worker threads; the minibuffer gets the best 1000

- **Date:** 2026-11-15
- **Context:** Invariant 5. The minibuffer matches every candidate against the input on the
  editor's thread at each key (MB-0005). A project may have 200,000 files. Measured with that
  many candidates in an ordinary prompt: 22.6 ms per key, three times the frame budget.
- **Decision:** A prompt can be *dynamic* (`Prompt::dynamic`, crate-internal): the minibuffer
  does not match its candidates but is handed them already matched, best first, with counts
  (`Editor::minibuffer_set_results`, `Minibuffer::progress`). A picker is such a prompt with a
  `Job` behind it (`core/src/pickers/worker.rs`), which is two threads around one shared
  state:
  - the *source* appends candidates in chunks: it reads `rg --files`, walks the directory,
    cuts a rope into lines, or runs searches (PICK-0005);
  - the *matcher* matches the input against the chunks there are, with the minibuffer's own
    `component_matches` and its ranking (exact, prefix, rest, each in the order given), and
    leaves the best `PICKER_LIMIT` (1000) with the number matched, the number there are and
    whether more are coming. It matches only new chunks when candidates arrive, and drops a
    pass the moment the input changes.

  The editor's thread sets the input (a lock held for a few instructions), takes the latest
  result in `Editor::poll_background` after the waker fires, and drops the job when the
  prompt closes, which stops the threads and kills the child. The candidates are freed by the
  matcher's thread. A result for an input that has since changed is not shown.
- **Measured:** with 200,000 candidates a key costs the editor's thread 6 µs at the median
  and 0.15 ms at worst; taking a result costs 20 µs at the median and 0.34 ms at worst. The
  worker needs about 20 ms per key. The test `a_slow_rg_does_not_hold_up_the_editor` checks
  the first with a slow scripted `rg`, and that the editor's thread matched nothing, by the
  per-thread counter `Work::candidates_matched`.
- **Consequences:** Moving the selection reaches the best 1000 only, and wraps among them;
  to reach the others, type more. Keys that come faster than a pass (20 ms at 200,000) show
  no results until the typing pauses, because a pass is dropped when the input changes. `TAB`
  does not complete in a dynamic prompt (the input is a pattern), and such a prompt requires
  a match.
- **A listing is sorted when it is complete.** `rg` lists in the order its threads reach the
  files, different on every run. Files are offered as they arrive and sorted by path once
  `rg` has ended, so the list is the same every time; the selection stays on its candidate
  when the list is replaced.
- **Not done:** narrowing (matching only the previous matches when the input grows), which
  would make a pass cheaper; scoring by file name before directory; recency; showing which
  parts of a candidate matched.
- **Alternatives:** matching on the editor's thread (the 22.6 ms above); a thread per
  keystroke (the candidates would have to be shared or copied per key anyway, and passes
  would pile up); the crate `nucleo` (a new dependency).

## PICK-0003 A project is the nearest `.jj` or `.git`, or else the nearest marker

- **Date:** 2026-11-15
- **Decision:** The project of a directory is the nearest directory from it upwards that
  contains `.jj` or `.git` (each directory is asked for `.jj` first; a directory or a file,
  so a git worktree counts). When no directory above has either, it is the nearest that
  contains one of `flake.nix`, `Cargo.toml`, `package.json`, `pyproject.toml`, `go.mod`.
  `Editor::project_of`. The project commands, run from a buffer, use the project of the
  buffer's file, or the file's directory when it is in no project. A buffer without a file
  uses the project its workspace was opened for (PICK-0008), otherwise the project of the
  process's working directory, otherwise that directory. `Editor::project_root`.
- **Nearest, not outermost.** A repository checked out inside another is its own project,
  whichever of the two systems either uses. Markers are consulted only when there is no
  version control above at all, so a crate in a repository belongs to the repository, and a
  crate in a Cargo workspace that is not under version control is its own project.
- **Finding it costs a few `stat` calls per directory level,** through the file-system choke
  point, on the editor's thread: when a file is opened and when a project command runs. It is
  not cached. Not measured by itself.
- **Known projects** are those a file was opened from and those named to `project-switch`,
  most recent first, at most 100 (`Editor::known_projects`). Nothing scans for projects
  (the owner's `SPC TAB S`, `project-remember-projects-under`, is not built).

## PICK-0004 Files are listed by `rg --files`; without `rg`, by a walk through the file-system choke point

- **Date:** 2026-11-15
- **Decision:** `project-find-file` runs `rg --files` in the project's directory: what `rg`
  lists by default, so hidden files and whatever ignore files name are left out. Candidates
  are paths relative to the project. When there is no `rg` (`ProcessErrorKind::NotFound`) the
  directory is walked instead, through `FileAccess::list`, skipping directories named `.git`,
  `.jj`, `target` and `node_modules`, entering a directory reached twice through links once,
  stopping after a million files. The walk reads no ignore files and lists hidden files.
  A listing that fails with nothing listed says why in the place of the candidates (`rg`'s
  own words, or the refusal to run it); what was listed before a failure is still offered,
  and then the reason is not shown.
- **Why not `walkdir`:** it reads the file system directly. Walking through `FileAccess`
  keeps `fs.rs` the only place the core's own code reaches files from, and lets the walk be
  tested against `MemFs`. No crate was added.
- **Measured:** 200,000 files in 0.15 to 0.32 s with `rg` (first files on show after 16 to
  92 ms) and 0.22 to 0.27 s by the walk; this repository in about 20 ms.

## PICK-0005 A search is `rg` run again for each input that is left alone for 50 ms

- **Date:** 2026-11-15
- **Decision:** `project-search` and `search-directory` read a regular expression. When the
  input has been unchanged for `SEARCH_DEBOUNCE` (50 ms, the owner's
  `consult-async-input-debounce`) and has at least `SEARCH_MIN_INPUT` (3) characters, the
  source runs

      rg --null --line-number --column --no-heading --color never --smart-case --hidden
         --glob !.git --glob !.jj --max-columns 500 --max-columns-preview --regexp INPUT ./

  in the directory and reads `path NUL line:column:text` lines as they come. A candidate is
  `path:line: text` with the path relative to the directory; it stands for the path, the line
  and the column of the first match on the line. The key that changes the input kills the
  running `rg` at once, on the editor's thread (a signal, not a wait); the next one starts
  after the debounce. A search stops itself after `SEARCH_LIMIT` (20,000) matches and says
  so. No match, a pattern `rg` cannot read, and a missing `rg` ("Searching needs ripgrep:
  there is no rg on PATH") are said in the place of the candidates.
- **Hidden files are searched** and case is smart, as in the owner's `consult-ripgrep-args`.
  The version control directories, which `--hidden` would bring in, are excluded. The
  owner's `--search-zip` is left out. So the search sees hidden files and the file finder
  does not; that follows `rg --files` and the owner's search settings respectively, and is
  one constant to change.
- **The results are not matched again:** everything `rg` prints matches the input. Consult's
  second pattern (`#regexp#filter`) is not built, so a long result list is narrowed by a
  better expression.
- **Alternatives:** `rg --json` (needs a JSON parser in the core for what three fields
  separated by a NUL and two colons give); `--vimgrep` (a candidate per match instead of
  per line, and the path is not delimited); searching in the core (no regular expressions
  there, no ignore rules, and it would be slower than `rg`).

## PICK-0006 Preview: the prompt's window shows the selected place, and closing puts back what it showed

- **Date:** 2026-11-15
- **Context:** The owner relies on consult's live preview (`consult-preview-key 'any`). A
  window shows a buffer; while a prompt is open the current buffer is the minibuffer and the
  window it was opened from keeps its buffer (`Editor::main_buffer`).
- **Decision:** While a search prompt or a line prompt is open, the window it was opened
  from shows the place of the selected candidate, whenever the selection changes by a key or
  by results arriving. For `search-lines` that is point of the same buffer. For a search it is
  the file of the match: the buffer that visits it, or a buffer made for the preview
  (`Editor::visit_file`). The window is scrolled so that the line is in its middle unless it
  is on show already. With nothing selected the window shows what it showed before.
- **`Editor::window_peek`** is the one new piece of the window model: show a buffer in the
  selected window at a point and a first line, remembering nothing. It does not go through
  `switch_to_buffer` (refused while a prompt is open, and it would record): the window's
  list of earlier buffers, the workspace's order of use, `winner-undo`'s history
  (`set_window_peeking`), the recent files and the undo history are untouched. The prompt's
  origin follows (`minibuffer_peek_origin`), so `main_buffer` and the mode line are the
  previewed buffer's and the windows' invariants hold during a preview.
- **Closing the prompt, by any key, first restores:** the window's buffer, point and first
  line; the point (and the window that owned it) of every other buffer that was shown.
  Aborting then removes the buffers the preview made. Accepting runs the prompt's action
  from the restored state, as if there had been no preview: `open_file` on the match, point
  on its line and column; the preview's buffers go, except the one that is now current. So
  the buffer left behind is "the one I was in", not the last one previewed.
- **Limits:** a file over 1 MiB (`PREVIEW_MAX_FILE_SIZE`) is not read for a preview, since
  the read is on the editor's thread (FILES-0006 measured 0.87 ms for 1 MiB); it is opened
  when chosen. A file open in another workspace is not previewed (a window shows only its
  own workspace's buffers); choosing it goes there. A file that cannot be read is not
  previewed. In those cases the window shows what it showed before.
- **Not done:** marking the match in the previewed text (there are no faces for it); preview
  in the file finder, the buffer switcher and recent files (consult previews those too);
  delaying the preview while the selection is moving. Not tried: a preview from a window
  that shows a web page.
- **Alternatives:** a preview window of its own (a split that comes and goes changes the
  layout under the prompt); reading the file into a node outside any workspace (a window
  cannot show it); making the candidate's buffer current as Emacs does (the minibuffer is
  the current buffer by MB-0001).

## PICK-0007 Recent files and known projects are part of the session

- **Date:** 2026-11-15
- **Decision:** `Editor::recent_files` (at most 200) and `Editor::known_projects` (at most
  100), most recent first. A file counts as opened when somebody asked for it:
  `Editor::open_file` (a file on the command line, a picker's choice) and `find-file`. A
  preview, a session being restored and `visit_file` do not count. `SavedSession` has two
  new lists, written as `(recent-files "…" …)` and `(projects "…" …)` in the session file
  and left out when empty; a build that does not know them passes over them and a file
  without them loads, so the session version stays 1. They are saved when the session is
  (on idle and on quit), and restoring a session replaces them.
- **`recent-files`** offers the list without looking at the files; choosing one that has
  gone says so and drops it. The current buffer's file is not offered.
- **Alternatives:** a file of their own next to the session (a second writer, a second
  format, for two short lists); keeping them in memory only.

## PICK-0008 The commands, their keys and their effect classes

- **Date:** 2026-11-15
- **Decision:**

  | Command             | Leader keys          | Without evil       | Effect   |
  |---------------------|----------------------|--------------------|----------|
  | `project-find-file` | `SPC SPC`, `SPC p f` | `C-x p f`          | external |
  | `project-search`    | `SPC ?`, `SPC s p`   | `C-x p g`, `M-s r` | external |
  | `search-directory`  | `SPC s d`            | `M-s d`            | external |
  | `search-lines`      | `SPC s s`, `SPC s l` | `M-s l`            | local    |
  | `recent-files`      | `SPC f r`            | `C-x C-r`          | external |
  | `project-switch`    | `SPC p p`            | `C-x p p`          | external |
  | `project-workspace` | `SPC TAB p`          | `C-x p w`          | external |

  The leader keys are the owner's; the others are Emacs's `project-prefix-map` and the
  owner's consult bindings under `M-s`. Each command takes a string argument in place of its
  prompt (a directory, or a path for `recent-files`), as the workspace commands do.
- **Effect classes.** A command that starts a program, reads a directory or opens a file is
  `external`, as `find-file` is: what it does is outside the editor and undo does not revert
  it. That includes the commands that only go on to list a project. `search-lines` is
  `local`: it moves point.
- **`SPC s s` was `search-forward`** (a stand-in); it is `consult-line` in the owner's
  configuration and is now `search-lines`. `/` is still `search-forward`.
- **`project-switch`** offers the known projects and takes any directory typed instead
  (`M-RET`); a directory inside a project means the project. It goes straight on to the file
  finder (the owner's `project-switch-commands`).
- **`project-workspace`** goes to the workspace named after the project's directory, making
  it at the end of the row when there is none, and opens the project's file finder there.
  Buffers without a file in that workspace then belong to the project, until the editor
  exits: the link from workspace to project is in memory, not in the session. Two projects
  whose directories have one name share a workspace. A project whose directory name reads as
  a number cannot name a workspace (WS rules) and the command says so.
- **The which-key groups** keep the names the owner's configuration gives them: `search`,
  `Project`, `File Management`.

## PICK-0009 What the prompt shows

- **Date:** 2026-11-15
- **Decision:** For a dynamic prompt the bottom line starts with the selected candidate's
  number, the number that match, `of` the number there are when that differs, and `…` while
  more are being found: `3/28 of 200000… Find file in edom: `. The candidate rows are
  reserved when the prompt opens (ten, MB-0007), since the candidates come later. With no
  candidate the first row gives the reason if there is one ("Type 3 characters to search",
  `rg`'s complaint), `…` while the work runs, and "No match" otherwise. The engine's redraw
  fingerprint includes `Minibuffer::results_revision`, because results change what is on
  screen without the input changing.
- **Not done:** thousands separators; the directory part of a path dimmed; a column for the
  line number.

## PICK-0010 Preview in the file finder, recent files and find-file

- **Date:** 2026-11-15
- **Context:** PICK-0006 left these out. With `consult-preview-key 'any` the owner sees the
  file under the selection in every file prompt.
- **Decision:** The preview is no longer part of a picker session: a prompt asks for one
  (`Prompt::preview`, crate-internal) and says what its candidates stand for
  (`Prompt::category`: a picker's targets, paths relative to a directory, buffer names). The
  editor keeps one preview for the open prompt (`Pickers::preview`), whatever kind of prompt
  it is, with the same rules as PICK-0006: the file's buffer if one visits it (at its own
  point), otherwise a buffer read for the preview (from the top), not over 1 MiB, not from
  another workspace, nothing remembered. The file finder (`SPC SPC`, `SPC p f`), recent files
  (`SPC f r`) and find-file (`SPC .`, `SPC >`) preview; write-file does not. find-file shows
  nothing while the input is a directory, since then the input itself is selected.
- **Buffers a preview made** go when the prompt is left unanswered. When it is answered, a
  picker's own action keeps the one it opens (PICK-0006); for any other prompt the editor
  removes them after the prompt's action has run (`Editor::finish_prompt`), except the
  buffer that is current then. So recent-files and find-file open the file in the buffer the
  preview read, and nothing else is left.
- **Each selection change reads a file** on the editor's thread when no buffer visits it
  (FILES-0006: 0.87 ms for 1 MiB). Holding `C-n` over a list of large files is the worst case;
  not measured.
- **Not done:** the buffer switcher (`SPC ,`) does not preview: showing a web page or a
  terminal in a window for a moment is untried, and switching buffers is not slow to undo.
- **Alternatives:** keeping a second, static-prompt copy of the preview logic (two places to
  restore windows from); removing preview buffers when the prompt closes and reading the
  chosen file again (one read more, and the session would see a buffer made and removed).

## PICK-0011 imenu by rules per language, line by line, on a worker thread

- **Date:** 2026-11-15
- **Context:** The owner's `SPC s i` is `consult-imenu`. There is no tree-sitter and no
  language server in edom, and the `regex` crate is not in the lock file (only
  `regex-syntax`, through another crate).
- **Decision:** `imenu` (`SPC s i`, `M-g i`, `local`) is a picker (`Source::Outline`) whose
  source runs the rules of `core/src/pickers/outline.rs` over the buffer's rope on the
  worker thread. The language comes from the file name: Rust, Nix, Agda, literate Agda
  (`.lagda.md`: headings, and Agda in `agda` code blocks), Lean, Typst, LaTeX, Emacs Lisp,
  Markdown, Org, the languages of the owner's configuration. Each language is a handful of
  rules written as string tests on one line:
  - Rust: `fn struct enum union trait type mod const static impl macro_rules!` after
    visibility and qualifiers.
  - Nix: an attribute path followed by `=` (not `==`), outside `''` strings.
  - Agda: `module data record`, and a name followed by ` : `.
  - Lean: `def theorem lemma abbrev instance structure class inductive axiom opaque` after
    attributes and modifiers, named in their `namespace`.
  - Typst: `=` headings and top-level `#let`. LaTeX: `\part` to `\subparagraph`.
    Emacs Lisp: `;;;` headings and `(defun` and its kin, `use-package` included.
    Markdown: `#` headings outside code blocks. Org: `*` headings outside blocks.

  A definition is shown under those it is nested in, joined by ` / `
  (`impl Editor / fn picker_open`, `Install / Nix`): code nests by indentation (Lean by
  `namespace`), headings by level, and code under the heading before it. All of the text is
  matched, so typing `fn` narrows to functions. A language without rules gets a message; a
  file with no definitions shows "No definitions found".
- **A page** (rendered or live) lists its headings, as `page-outline` does: the elements
  whose role is heading, from the `elements` query (at most 1000, on the editor's thread),
  nested by `h1`..`h6`. A rendered page is previewed by point; a live web page is not
  (scrolling the page could not be put back), and choosing a heading there also gives it the
  page's focus, which scrolls it into view (`web_focus_node`, as `go-to-heading` does).
- **Limits:** one line at a time, so a signature split over lines before its name is missed
  and a line in a string that looks like a definition is taken for one; Agda's top-level
  definitions are not nested under the module, which is not indented.
- **Alternatives:** the `regex` crate (a new dependency; asked about in the report);
  tree-sitter (heavy, and a decision for row 8); consult-imenu's grouping by kind
  ("Functions", "Variables"): the kind is a word of the text instead.
- **Changed (2026-11-15):** `regex` came into the lock file with tree-sitter and the owner
  approved using it. Each language's line rules are now regular expressions (compiled once,
  `LazyLock`), as imenu's generic expressions are: Rust's visibility, qualifiers and item
  keyword are one expression, so are Lean's attributes and modifiers (now in any order, and
  an attribute may hold one level of brackets), Nix's attribute path, Elisp's definers and
  headings, LaTeX's sectioning commands, and the Typst, Markdown and Org headings. What a line
  cannot tell (comments, code blocks, Nix strings, Lean namespaces, nesting) is still carried
  from line to line in code, and so are the parts no regular expression matches well
  (`impl<...>` with nested generics, LaTeX titles with nested braces). Tree-sitter is in the
  build now (SYN-0001) but imenu still does not use it.

## PICK-0012 embark-lite: `C-.` is a prefix of actions in the minibuffer

- **Date:** 2026-11-15
- **Context:** `search-and-completion.el` binds `C-.` to `embark-act` and `C-;` to
  `embark-dwim` in the minibuffer (vertico's map and evil's states), loads embark-consult
  and wgrep. Embark asks for one more key and lists the keys with which-key.
- **Decision:** `C-.` is a prefix in the minibuffer layer, labelled "Act", so which-key shows
  the actions; the key after it runs one. Embark's keys, for the candidate kinds the pickers
  have:

  | Key | Command | File | Buffer | Search match | Line |
  |---|---|---|---|---|---|
  | `C-. o` | `embark-other-window` | find-file-other-window | switch-to-buffer-other-window | the match in another window | no |
  | `C-. w` | `embark-copy` | absolute path | name | the text | the text |
  | `C-. k` | `embark-kill-buffer` | no | kill-buffer | no | no |
  | `C-. d` | `embark-delete-file` | delete after a yes | no | no | no |
  | `C-. r` | `embark-rename-file` | read a new name, rename | no | no | no |
  | `C-. E` | `embark-export` | no | no | all matches | the matching lines |

  `C-;` is `exit-minibuffer` (embark-dwim's default action in a prompt is accepting). Every
  action leaves the prompt first (`embark-quit-after-action`), so the window the prompt came
  from is put back and the action acts from there. An action that is not for the selected
  candidate fails and leaves the prompt open.
- **Export** puts the candidates into a new read-only buffer `*Embark Export: INPUT*`, a
  header line and then one candidate per line: for a search all its matches (up to
  `SEARCH_LIMIT`, not only the 1000 shown; `Job::all`), for a line picker or imenu the lines
  that match the input. Its layer `export` (precedence of the node layers, above evil's
  states) binds `RET` to `export-goto`, which opens the line's place in another window, as
  grep-mode's `compile-goto-error` does. Where each line leads is kept in memory beside the
  buffer, not parsed from the text, so it is lost on restart (the session brings the text
  back without it).
- **Delete and rename** use the file-system choke point's `remove_file` and `rename` from
  the dired work (DIRED-0001..0003): delete asks yes or no, as embark confirms `delete-file`,
  and leaves the buffers visiting the file; rename refuses a name that exists and moves the
  buffers visiting the file with it (`files_moved`). Directories are refused; a dired buffer
  showing the directory is not refreshed.
- **Not done:** copying a file (embark's `c`). wgrep (editing the exported list to edit the
  files; done in PICK-0014). Exporting files (embark gives dired) and buffers (ibuffer;
  PICK-0014 exports both as lists). `C-.` outside the
  minibuffer (acting on the thing at point). `C-h B`.
- **Alternatives:** a transient layer turned on by `C-.` (unbound keys would then insert
  into the input); a second prompt listing the actions (a prompt cannot open over a prompt).

## PICK-0013 The mode line follows the owner's doom-modeline

- **Date:** 2026-11-15
- **Context:** `ui.el` sets doom-modeline's main line to `workspace-name modals matches
  process buffer-info vcs remote-host buffer-position selection-info` on the left and `misc-info
  minor-modes input-method buffer-encoding major-mode check` on the right. STATUS asked where
  a web page's zoom and the blocker's state should show.
- **Decision:** three spans (`engine/src/view.rs`, `window_mode_line_text`):
  - left: the evil state, the buffer's name, `[+]`, `[RO]` for a read-only buffer that is not
    a page or a terminal, the file or the page's URL (as before);
  - position: `line:column`, then Emacs's `%p` (`Top`, `Bot`, `All`, `42%`, by lines), then in
    visual state the selection (`9C`, `9C 2L`, `3L`, doom's selection-info);
  - right, at the right end: a terminal's last exit code when it is not 0 (`exit 1`, from
    OSC 133), a web page's zoom when it is not 100% (`110%`), the blocker for a web page
    (`blocking`, `blocker starting`, `blocker off here`, `blocker off`), `CRLF` for a file
    saved with those endings, the project's name, and the kind of buffer named as a major
    mode (`Rust`, `Typst`, `Text`, `Terminal`, `Web`, `Page`, `Fundamental`).
- **Zoom and blocker on the right**, where doom-modeline puts misc-info: they are about the
  page, not its place, and appear only on web pages.
- **Encoding only when it is not the default** (doom-modeline's `nondefault`): everything is
  UTF-8 and nearly every file LF, so the default would be the same words on every line.
- **The project is cached** per directory (`Editor::buffer_project_name`), because finding it
  costs `stat` calls and the mode line is computed twice per window per frame. The cache
  lives as long as the editor; a repository made later under an open file is not noticed.
- **Measured:** 8.6 µs per mode line at the median, 9.0 µs at p99, in a debug build on a
  loaded machine (`measure_the_mode_line_text`, `docs/design/measurements.md`).
- **Not done:** vcs (the branch: needs reading `.jj`/`.git` or a process), anzu's match count,
  checkers (no flycheck), the workspace name (it is on the echo line already), icons.
- **Pages (2026-11-16):** a window that shows a page has the browser bar instead of the name
  and the URL (WV-0026, `docs/design/decisions/webview.md`).

## PICK-0014 Exports of every prompt; `C-c C-e`; the wgrep package edits an exported search

- **Date:** 2026-11-18
- **Context:** the owner: "grep for something, export it, edit that buffer with evil and
  then execute all of those edits at once" (embark-export and wgrep). Doom binds
  embark-export to `C-c C-e`.
- **Export (core).** `C-c C-e` in any prompt, as well as `C-. E`, exports the candidates
  the prompt shows, in its order, as its matcher ranked them (decision 0049): a search all
  its matches, a line picker, imenu, xref or diagnostics the lines shown. Every kind of
  prompt exports now: places (matches, lines) go to a place in another window on `RET`;
  files (the project picker, find-file, recent files) are visited; buffers are switched to;
  anything else runs the prompt's own action on the line's candidate, as if it had been
  accepted. A place is listed as grep prints it, `file:line:` (`line:` for a line of a
  buffer) and the line as the file has it now (read from the buffer visiting it, else the
  file), so that edits can be written back. Each line carries the `export-entry` text
  property, its number, so the line is found however the text around it is edited. The
  export's keys are context layers (`export/normal`, `export/emacs`), so `RET` in insert
  state is a newline. `g r` (`g` without evil) runs an exported search again with the same
  input in the same directory and lists what it finds instead; refused while a package
  says there are edits not written back (the service `service::ExportBusy`; it was `Hook::ExportBusy` when written).
- **wgrep (package `wgrep`, `packages/wgrep`).** On the event `event::AfterExport` (first `Hook::Exported`) it makes an export
  of places writable and the prefixes and line ends read-only, with a new core text
  property `read-only`: nothing is inserted strictly inside such text, typing at point
  inside it types after it (so `cc` works), and a deletion that crosses it deletes only
  the text around it (so `dd` empties a line's text). Each line remembers its text.
  `wgrep-finish-edit` (`C-c C-c`, `Z Z`) replaces each changed line in its file's buffer
  (the file is visited if no buffer has it), bottom up, one transaction per file, and saves
  the buffers; a line whose file line no longer has the text it had is skipped, marked
  with the face `wgrep-conflict` and counted in the message; the rest are applied.
  `wgrep-abort-changes` (`C-c C-k`, `Z Q`) gives every line its text back.
  `wgrep-mark-deletion` (`C-c C-d`, wgrep's own key) marks the line (face `wgrep-delete`)
  so that its file line is deleted, not emptied; an applied deletion leaves the list. The
  mode line says `wgrep: N edited` while there are edits. Disabled, the package leaves the
  exports read-only lists, as the core makes them. The package works through the facade:
  `exported_places`, `exported_entry_at`, `set_exported_place_line` (lines below an
  applied edit of the same file move) and the two hooks.
- **Not done:** an export of files is a list, not a dired buffer (embark gives dired).
  An edit that adds lines to a line moves the lines below it in the file but not the
  numbers shown in their prefixes, as wgrep. `:s` over a prefix is refused as a whole.
- **Alternatives:** wgrep as part of the core (the owner wants it a package); a separate
  `wgrep-change-to-wgrep-mode` step before editing (the owner edits the export directly);
  read-only prefixes by refusing every edit that touches them, as Emacs does (`dd` and
  `cc` would fail on every line).

## PICK-0015 wgrep applies all or nothing, as far as it can

- **Date:** 2026-11-21
- **Context:** `wgrep-finish-edit` applied and saved one file after another. When visiting
  or saving a later file failed, the earlier files were written but their lines kept their
  old originals and no message said what had happened, so the next finish saw them as
  conflicts (`spec/packages/wgrep.md`, then D1). An export the package could not take was
  left read-only without a word.
- **Decision:** three phases. First every target is found or visited and every line
  checked; a failure changes nothing (`wgrep: nothing applied: MESSAGE`). Then every
  target's transaction is made; if one fails, the ones made are taken back (the target's
  differing text replaced by what it was, and marked unmodified if it was) and nothing is
  applied. Then the saves, in path order; if one fails, it and the targets after it are
  taken back, those saved before count as applied (their lines' originals, moved places
  and removed lines are updated), and the error gives the usual message, the file that
  could not be saved and how many after it were not applied. An export with fewer lines
  than places says why it stays read-only. The decision's `Hook::Exported` and
  `Hook::ExportBusy` are `event::AfterExport` and `service::ExportBusy` in the package API.
- **Alternatives:** write every file before marking any buffer saved, and write the old
  text back to the files already written when one fails (a second write that can fail as
  well, and a window where files on disk disagree with their buffers); an undo of the
  failed transactions through the undo tree (the package API has no per-buffer undo; a
  taking-back transaction is in the log, and is part of the command's one undo step).
- **Tested:** `packages/wgrep/tests/wgrep.rs`:
  `an_edit_that_fails_applies_nothing_and_takes_back_what_was_made`,
  `a_save_that_fails_keeps_what_was_saved_and_takes_back_the_rest`.

## PICK-0016 wgrep's places follow their files' edits

- **Date:** 2026-11-21
- **Context:** an export's places were line numbers, moved only by wgrep's own applied
  edits. An edit made to a file since the export (a line typed above a place, a revert)
  left the number pointing at another line, and where that line had the place's text (a
  `}`, a blank line) the edit was written to it (`spec/packages/wgrep.md` R23). Two export
  lines of one file line (two references on it) were applied one over the other (R22), and
  moving the places scanned the whole export once per edit (P1).
- **Decision:** while a buffer holds a target (open at the export, or visited after it:
  `event::VisitFile`), each place keeps a range of owner `wgrep-place:EXPORT` over its line
  and line end there, which moves as a mark at the line's start does. At a finish the
  place's line is the line its range starts; a range emptied, no longer at a line's start,
  or gone (the text replaced) makes the place lost, a conflict from then on. A killed
  buffer leaves its places at the line their range stood at. A target no buffer held is
  taken at the place's line, as before, behind R7's comparison. Changes of one target line
  are skipped unless they are one edit. After a finish each target's places get new
  ranges at their new lines, found by a binary search over the sums of the edits above
  them.
- **Alternatives:** the core's exported place made a mark itself (a core change for one
  package's need, and the core's places are also used by `RET` without wgrep); keeping
  line numbers and comparing more context than the line (still writes to the wrong line
  when the context repeats); the last of two edits of one line winning (silently throws an
  edit away).
- **Tested:** `packages/wgrep/tests/wgrep.rs`:
  `a_place_moves_with_the_edits_made_to_its_target_since_the_export`,
  `a_place_whose_line_was_deleted_since_the_export_is_a_conflict`,
  `two_changes_of_one_target_line_are_both_skipped_unless_they_are_the_same`,
  `many_edits_that_add_lines_finish_in_time_and_move_every_place`.
