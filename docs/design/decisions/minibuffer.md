# Decisions: the minibuffer and completion

Same format as `../decisions.md`. The model is the project owner's Emacs configuration
(`search-and-completion.el`, `evil.el`, `keybinds.el`): vertico with `vertico-cycle`, orderless,
marginalia annotations, and `evil-want-minibuffer`.

## MB-0001 The minibuffer is a text node that a prompt makes current

- **Date:** 2026-11-14
- **Context:** Invariant 1 wants the minibuffer in the tree, not a widget beside it. Invariant 2
  wants its keys to be named commands that `describe-key` explains.
- **Decision:** The minibuffer is an ordinary text node under the root, named ` *minibuffer*`.
  `Editor::prompt` makes it the current buffer; accepting or aborting makes the buffer that was
  current before current again. Because it is the current buffer, the ordinary commands
  (`self-insert-command`, `delete-backward-char`, `kill-line`, evil's motions and operators) edit
  the input through the transaction path with no special case, and `Editor::text` and
  `Editor::point` refer to the input while a prompt is open. `Editor::main_buffer` names the
  buffer a window should show as its text.
- **The node is created by the first prompt,** not with the editor, so the first buffer a host
  creates is still node 2. It is reused by every later prompt.
- **One prompt at a time.** A command that prompts while a prompt is open fails with
  `minibuffer-active` and the message "Command attempted to use minibuffer while in
  minibuffer"; the open prompt is untouched. A prompt's action may open the next prompt, because
  it runs after the minibuffer has been left.
- **The current buffer cannot change under a prompt.** `Editor::switch_to_buffer` fails while a
  prompt is open, and the minibuffer is never a buffer to switch to or to cycle through
  (`next-buffer`, `switch-to-buffer`'s candidates). `Editor::buffers` still lists it: it is a
  text node.
- **Alternatives:** a minibuffer struct outside the tree with its own text and key handling
  (two kinds of text, two key paths); a new `NodeKind` (nothing about the node differs from a
  buffer; the prompt state belongs to the editor).

## MB-0002 Keys are layers that are on in the minibuffer node

- **Date:** 2026-11-14
- **Decision:** Three layers at precedence 400, above the evil layers (at most 300) and below
  the prefix-argument layer (1000). They are enabled in the minibuffer's node only, with the
  existing per-buffer switch, and only while a prompt is open.

  | Layer               | On when                          | Binds                                         |
  |---------------------|----------------------------------|-----------------------------------------------|
  | `minibuffer`        | a prompt is open                 | `RET`, `M-RET`, `TAB`, `C-n`, `C-p`, `<down>`, `<up>`, `C-g` |
  | `minibuffer-normal` | and evil is in normal state      | `j`, `k`, `ESC`                               |
  | `minibuffer-emacs`  | and evil is off                  | `ESC`                                         |

  The commands are `exit-minibuffer`, `exit-minibuffer-with-input`, `minibuffer-complete`,
  `minibuffer-next-candidate`, `minibuffer-previous-candidate` and `minibuffer-keyboard-quit`.
  Outside a prompt they fail with `no-minibuffer`.
- **Evil.** A prompt starts in insert state. `ESC` in insert state is evil's own
  `evil-normal-state`; `ESC` in normal state aborts, as `evil-want-minibuffer` does. `j` and `k`
  are text in insert state and move the selection in normal state, which is what the owner's
  `my/vertico-next-or-self-insert` does with one command; here it is two layers, so
  `describe-key` gives the true answer in each state. The normal-state layer goes off while an
  operator is pending, so `d j` is still a motion. The minibuffer is a buffer and has an
  evil state of its own like any other (EV-0011): the buffer below keeps the state it was in
  (normal, insert, or visual with its selection) while the prompt is open and is in it when
  the prompt closes. The prompt's own state is dropped on closing, so every prompt starts in
  insert state.
- **Evil hooks.** `evil_sync_layers` calls `minibuffer_sync_layers`, `evil_before_key` marks
  keys typed into a prompt as not repeatable by `.`, `describe-key`'s lookup after an operator
  leaves out `minibuffer-normal`, and `cycle_buffer` skips the minibuffer. Those are the only
  changes under `core/src/evil/`.
- **Alternatives:** one layer with commands that test the evil state (the owner's approach;
  `describe-key` would then report a command that sometimes inserts); a separate key path for the
  prompt (violates invariant 2).

## MB-0003 A prompt and what happens with its answer

- **Date:** 2026-11-14
- **Decision:**

  ```rust
  pub struct Candidate { pub text: String, pub annotation: Option<String> }

  impl Prompt {
      pub fn new(prompt: impl Into<String>, action: PromptAction) -> Prompt;
      pub fn call(prompt: impl Into<String>,
                  action: impl Fn(&mut Editor, &str) -> Result<AfterPrompt, WireError>
                          + Send + Sync + 'static) -> Prompt;
      pub fn candidates(self, candidates: Vec<Candidate>) -> Prompt;
      pub fn require_match(self, on: bool) -> Prompt;
      pub fn initial_input(self, input: impl Into<String>) -> Prompt;
  }
  pub enum PromptAction { Command(String), Call(PromptFn) }
  pub enum AfterPrompt { Done, Run { command: String, prefix_arg: Option<i64>, args: Vec<Value> } }

  impl Editor {
      pub fn prompt(&mut self, prompt: Prompt) -> Result<(), WireError>;
      pub fn minibuffer(&self) -> Option<&Minibuffer>;   // prompt, candidates, matches, selection
      pub fn abort_prompt(&mut self) -> bool;
      pub fn main_buffer(&self) -> BufferId;
      pub fn minibuffer_buffer(&self) -> Option<BufferId>;
      pub fn run_command_with_args(&mut self, name: &str, prefix_arg: Option<i64>,
                                   args: Vec<Value>) -> KeyOutcome;
  }
  ```

- **The action runs after the minibuffer is left, as the outcome of the accepting key.**
  `exit-minibuffer` closes the prompt and leaves the answer with the editor. When that command
  has finished, the editor runs the action as a command of its own: its own undo group, the
  restored buffer as the current buffer. `PromptAction::Command` runs the named command with the
  answer as its one argument (`Invocation::args`, new; for a Lisp command the `args` of the
  `RemoteInvocation`, which the protocol's `invoke` already carries). `AfterPrompt::Run` does the
  same for a command the closure chose. Either way the result of `Editor::handle_key` for the
  accepting key is that command's outcome, so a Lisp command comes back as `KeyOutcome::Remote`
  and `Session` forwards it with no change to `lisp-host`.
- **Lisp-defined prompts later.** A future protocol message would carry a prompt string,
  candidates, the two flags and a command name, and map onto
  `Prompt::new(.., PromptAction::Command(name))`. The answer reaches the Lisp command through the
  existing `invoke` arguments. No protocol message was added now.
- **`execute-extended-command` and the prefix argument.** The closure captures the prefix
  argument `M-x` was given and passes it on in `AfterPrompt::Run` (`C-u 3 M-x`, or a count before
  `SPC :`). The prompt then reads `3 M-x `.
- **Effect classes.** The four prompting commands are `local`: run on their own they open a
  prompt. What `M-x` does to buffers is the chosen command's effect, and that command is run by
  name, so a later check on effect classes sees it. This follows EV-0002.
- **Alternatives:** the closure runs the chosen command itself (it would run nested inside
  `exit-minibuffer`, share its undo group, and a Lisp command could not be handed back to the
  caller); a blocking `read_string` (the core has no nested event loop, and input must not
  block).

## MB-0004 Minibuffer edits are in the one log and in an undo history of their own

- **Date:** 2026-11-14
- **Context:** Invariant 3: every mutation is a transaction in one log. But `u` in a buffer must
  not undo what was typed into a prompt.
- **Decision:** Edits to the minibuffer go through `Editor::edit` like any other and are entries
  in `Editor::log`. While a prompt is open the editor's undo tree is swapped for a fresh one that
  belongs to the prompt, and the buffers' tree is put back when the prompt closes. So undo and
  redo inside a prompt work on the input and cannot reach a buffer; after the prompt the buffers'
  history is exactly what it was, and the prompt's steps are gone. The undo and redo entries the
  prompt made stay in the log. The held undo group of a visit to insert state is set aside and
  restored the same way, so `M-x` from insert state does not split that visit, and a native
  command chosen there joins it. This is the one exception to "leaving a buffer ends the
  undo step of its insert" (EV-0011): a prompt is not a visit elsewhere. It holds only when
  the prompt closes over the buffer it was opened from, still in insert state.
- **Setting up the input** (clearing the node, inserting the initial input) is logged but is
  not a step the prompt's undo can revert.
- **Alternatives:** dropping the prompt's steps from the shared tree on exit (the tree is
  append-only, and undo inside the prompt could walk into buffer history); not logging minibuffer
  edits (violates invariant 3); one undo tree per buffer (a larger change to A-0006 than this
  needs).

## MB-0005 Completion in the style of orderless, ranked exact, prefix, rest

- **Date:** 2026-11-14
- **Found in the owner's configuration:** `completion-styles '(orderless basic)` with the
  matching styles literal, prefixes, initialism and regexp; vertico with `vertico-cycle t` and
  `vertico-count 20`; marginalia for annotations.
- **Decision:** The input is split at spaces. A candidate matches when every component matches
  it, in any order, ignoring case. A component matches as a substring (`buf`), as word prefixes
  (`sw-b` for `switch-to-buffer`: the pieces `sw` and `-b` in order, each starting at a word
  boundary) or as an initialism (`eec` for `execute-extended-command`). Annotations are not
  matched. Ranking: candidates equal to the input, then candidates that start with it, then the
  rest, each class in the order the prompt gave them.
- **Selection.** The first match is selected and typing selects the first match again.
  Moving wraps (`vertico-cycle`). In a prompt that takes any input, the input itself is one more
  place after the last candidate, as in vertico; `RET` there, or with no match, accepts the input
  as typed, and `M-RET` (`vertico-exit-input`) accepts it whatever is selected. A prompt that
  requires a match answers `RET` on unmatched input with "No match" and stays open. `TAB`
  replaces the input with the selected candidate (`vertico-insert`).
- **Not done:** orderless's regexp style (no regexp engine in the core; a dependency was not
  worth it for this), smart case, history and recency ordering, vertico's sorting by length.
  Matching is recomputed from scratch on each change of the input, which is linear in the number
  of candidates; the lower-cased candidate texts are computed once per prompt.

## MB-0006 The commands and their keys

- **Date:** 2026-11-14
- **Decision:**

  | Command                    | Keys                              | Candidates            |
  |----------------------------|-----------------------------------|-----------------------|
  | `execute-extended-command` | `M-x`, `SPC :`                    | commands, match required |
  | `switch-to-buffer`         | `C-x b`, `SPC ,`, `SPC b b`       | buffer names; a new name creates a buffer |
  | `describe-command`         | `C-h f`, `SPC h f`                | commands, match required |
  | `where-is`                 | `C-h w`, `SPC h w`                | commands, match required |

  A command candidate is annotated with its effect class and up to three of its keys. A buffer
  candidate is annotated with its line count; the current buffer comes last, so `RET` on an empty
  input goes to another buffer. `describe-command` stands in for the owner's `describe-function`
  on `SPC h f`: commands are the functions there are.
- **Leader keys.** Only entries of `keybinds.el` with the same meaning are bound. `SPC ,` and
  `SPC b b` are `consult-buffer` there. These supersede the "needs a minibuffer" line of EV-0009
  for `SPC ,`, `SPC b b`, `SPC :`, `SPC h f` and `SPC h w`; `SPC b B`, `SPC h v` and `SPC h o`
  stay unmapped (workspaces, variables, symbols).

## MB-0007 Rendering

- **Date:** 2026-11-14
- **Decision:** The view draws a prompt from `Editor::minibuffer` alone, so any front end that
  builds a scene with the renderer gets it; `app.rs` only adds the prompt to its redraw
  fingerprint. The bottom line shows `selected/matches`, the prompt string and the input, with
  the cursor in it (a bar in evil insert state), followed in brackets by the keys of an
  unfinished command or the last message. Above it are up to ten candidate rows
  (`MAX_CANDIDATE_ROWS`), the first match at the top, the selected row highlighted and the
  annotations dimmed in one column. The rows scroll with the selection. Their number is fixed
  while a prompt is open (the smaller of ten and the number of candidates, less on a short
  frame), so the text above does not move as matches come and go. The buffer the prompt was
  opened from stays visible above with a hollow cursor. `Renderer::prompt_rects` reports the rows
  for tests.
- **Cost.** Only the rows shown are laid out, through the per-line layout cache. The prompt
  line is rebuilt as one string each frame.
- **The view reads visible lines from the rope.** It used to copy the whole buffer text every
  frame and scan it for line starts. It now asks the buffer for the line of point and takes each
  visible line as a rope slice, so a scene build does not depend on the buffer's size. One run of
  the ignored test `scene_build_time_does_not_grow_with_the_buffer` (debug build, Apple Silicon
  laptop, 800x600 frame): 0.47 ms, 0.68 ms and 0.40 ms median for buffers of 1 thousand, 100
  thousand and 1 million lines, while copying the text once took 5 µs, 0.36 ms and 2.8 ms.
- **Not done:** a line break in the input is shown as `⏎` on the one line; the minibuffer does
  not grow. The annotation column is aligned over the rows shown, so it can shift while
  scrolling. Prompt and candidates use the echo area's colours; there are no faces for the
  matched parts of a candidate.

## MB-0008 savehist-mode keeps the histories across runs

- **Date:** 2026-11-21
- **Context:** Emacs's savehist keeps the minibuffer's histories (`M-p`, `M-n`) from one run
  to the next; edom kept them for the run only, while the picks (decision 0049) were kept.
- **Decision:** `savehist-mode`, a global minor mode, off by default as Emacs's is
  (`(setopt savehist-mode #t)` in an init file). On, the histories are read once from
  `minibuffer-history` beside the session (`Editor::set_savehist_file`), what the file holds
  going before what this run answered, and the file is written in the background 2 s after
  an answer, and at quit, with owner-only permissions, by the picks' writer
  (`core/src/savehist.rs`, `core/src/picks.rs`'s `Writer`). Off, the file is no longer
  written and keeps what it has. A file that cannot be read (too large, not UTF-8, not
  `(edom-histories`, another version) is neither read nor written over, as the picks file
  is; the mode then says why and keeps the run's histories.
- **Secrets.** A secret prompt keeps no history, so nothing it read reaches the file;
  `Prompt::history` given after `Prompt::secret` no longer gives one back a history.
- **Alternatives:** on by default (an owner who never asked would find answers on disk);
  saving in the session file (the session is rewritten often and is read by more code);
  Emacs's `savehist-additional-variables` (edom's other state has its own files).
- **Tested:** `core/tests/minibuffer.rs::savehist_mode_keeps_the_histories_across_runs`,
  `core/src/savehist.rs`'s unit.

## MB-0009 What a candidate stands for, and its own annotation

- **Date:** 2026-11-21
- **Context:** a prompt with a completion source shows candidates as names under a base
  (`main.rs` under `~/src/`), and accepting one answers its full form. `M-RET` and `RET`
  with nothing selected compared the input with the texts, so with a required match a full
  path was never taken. And under a category, a Lisp candidate's own annotation
  (`completing-read`'s `(TEXT ANNOTATION)`) was only handed to the annotators: with none
  answering (marginalia disabled, or a candidate it does not know) nothing was shown.
- **Decision:** a required match compares the input with the candidates' full forms
  (`Minibuffer::is_candidate`). Under a category the first annotator to answer decides; an
  empty answer shows nothing (marginalia's `none`, which now answers empty rather than not
  at all); when none answers, the candidate's own annotation is shown, as Emacs's
  `completing-read` shows an `annotation-function`'s when marginalia has no annotator for
  the category.
- **Also:** ties between equal scores go to the candidate with fewer characters, not
  bytes, so a non-ASCII candidate is not passed over for an ASCII one of its length.
- **Tested:** `core/tests/minibuffer.rs::m_ret_with_a_required_match_takes_a_candidates_full_form`,
  `packages/marginalia/tests/marginalia.rs::a_candidates_own_annotation_shows_when_no_annotator_answers`,
  `core/src/matching.rs::tests::ties_go_to_the_candidate_with_fewer_characters_not_bytes`.

## MB-0010 Matching and spelling compare text in NFC, through icu_normalizer

- **Date:** 2026-11-22
- **Context:** macOS file names may be stored decomposed (NFD) while keys type composed
  text, so `café` typed did not match a file named `cafe` and U+0301, and jinx flagged an
  NFD word its personal list held in NFC (`spec/input/minibuffer.md` R98,
  `spec/packages/jinx.md` D9).
- **Decision:** `edom_core::nfc` (re-exported by `edom_api`) composes text to NFC with
  `icu_normalizer` 2.3, which the build already had through `url`'s IDNA, used with its
  compiled data and no other feature; the owner approved it as a direct dependency on
  2026-11-22. The prompts' `fold` lowers case and then composes; jinx keeps its lists in NFC
  and looks words up so. Text that is NFC already (most) is borrowed, not copied.
- **Alternatives:** `unicode-normalization` (a new crate in the build); comparing by
  stripping combining marks (matches `cafe` for `café`, which NFC does not).
- **Tested:** `core/src/matching.rs::tests::a_composed_input_matches_a_decomposed_name`,
  `packages/jinx/src/lib.rs::tests::a_personal_word_is_one_word_in_either_unicode_form`.

## MB-0011 A Lisp package matches its own prompt's candidates as the input changes

- **Date:** 2026-12-31
- **Context:** a native package could replace an open prompt's candidates
  (`minibuffer_replace_candidates`) and a picker matches its own; a Lisp package could only
  give a list before the prompt opened. A search whose results come from the network (a
  music service's catalogue) needs both the input and the list while the prompt is open.
- **Decision:** two functions of the control Lisp, `minibuffer-contents` (Emacs's) and
  `minibuffer-set-candidates` (edom's), native commands on the library's list, so nothing in
  the protocol changes. They reach only a prompt the asking principal opened, never a secret.
  Once a package has given candidates the core no longer matches them: the order and what is
  shown are the package's. The package looks at the input from a timer, which also spares
  the network a request for every key.
- **Alternatives:** a function as `completing-read`'s collection, as Emacs has: it answers
  at once, where a search answers later, so results would still need a way in; a hook on
  the prompt's input: a run of the Lisp for every key.
- **Tested:** `tests/integration/tests/lisp_builds.rs::a_package_gives_its_own_prompt_candidates_as_its_input_changes`.
