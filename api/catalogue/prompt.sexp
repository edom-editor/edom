;; prompt.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Prompts and messages"
       ""
       "The minibuffer, pickers, transient menus, exports and the echo area."))

(operation minibuffer
  (doc "The active prompt, if there is one.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "minibuffer")
        (signature "(&self) -> Option<&Minibuffer>")))

(operation minibuffer-replace-candidates
  (doc "Replace the prompt text and the candidates of the open prompt `serial`, which must not"
       "be a dynamic one, and match them against the input typed so far. `folded` is each"
       "candidate's text in lower case, made off the editor's thread by the caller. The"
       "selection stays on the candidate it was on when that is still there. Returns whether"
       "the prompt took them.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "minibuffer_replace_candidates")
        (signature "(&mut self, serial: u64, prompt: String, candidates: Vec<Candidate>, folded: Vec<String>) -> bool")))

(operation refresh-annotations
  (doc "Forget the annotations worked out for the open prompt, so that they are asked for"
       "again (the annotators changed how much they say: `marginalia-cycle`).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "refresh_annotations")
        (signature "(&mut self)")))

(operation prompt-for-path
  (doc "Prompt for a path with completion and run `command` with the answer. The input"
       "starts as the directory of `buffer`.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "prompt_for_path")
        (signature "(&mut self, prompt: &str, buffer: BufferId, command: &str) -> Result<(), WireError>")))

(operation pick-places
  (doc "Open a picker with preview of `places` in files, each shown as its path relative to"
       "`root`, its line number and the text of the line (read off the editor's thread) or"
       "its note: a language server's references or diagnostics.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "pick_places")
        (signature "(&mut self, root: PathBuf, prompt: String, places: Vec<FilePlace>) -> Result<(), WireError>")))

(operation record-pick
  (doc "Remember that `text` was picked from the list `list`.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "record_pick")
        (signature "(&mut self, list: &str, text: &str)")))

(operation pick-order
  (doc "The places of the list `list`'s remembered picks, 0 first: what a list sorts its"
       "candidates by after the tier of their match.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "pick_order")
        (signature "(&self, list: &str) -> PickOrder")))

(operation picked-places
  (doc "For each of `texts`, its place in [`Ed::pick_order`] (`u32::MAX` if never"
       "picked); empty if nothing was picked from `list`.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/prompt.rs" "picked_places")
        (signature "<S: AsRef<str>>(&self, list: &str, texts: &[S]) -> Vec<u32>")))

(operation add-completion-function
  (doc "Add a completion function for this package (Emacs's `completion-at-point-functions`,"
       "spec/packages/model.md R72): asked for the candidates at point after a pause in"
       "typing or at `completion-at-point`, and, when it promised them for later, told by"
       "`cancel` that typing went elsewhere; `exit` runs after one of its candidates was put"
       "in. It goes when the package is disabled.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/prompt.rs" "add_completion_function")
        (signature "(&mut self, name: &str, complete: crate::completion::CompleteFn, cancel: Option<fn(&mut Ed<'_>)>, exit: Option<crate::completion::ExitFn>)")))

(operation completion-offer
  (doc "Show candidates at point: those the completion function `function` promised for"
       "later.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "completion_offer")
        (signature "(&mut self, function: &str, completion: crate::completion::Completion)")))

(operation completion-session
  (doc "The candidates shown at point, if any.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "completion_session")
        (signature "(&self) -> Option<&crate::completion::CompletionSession>")))

(operation completion-abort
  (doc "Close the candidates shown at point.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "completion_abort")
        (signature "(&mut self)")))

(operation preview-place
  (doc "Where a candidate named `name` of a prompt of `category` goes, for its preview, as"
       "a package says ([`service::PreviewPlace`]).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "preview_place")
        (signature "(&self, category: Category, name: &str) -> Option<(PathBuf, usize)>")))

(operation url-candidates
  (doc "The pages packages offer the URL prompt ([`service::UrlCandidates`]).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "url_candidates")
        (signature "(&self) -> Vec<UrlCandidate>")))

(operation transient-open
  (doc "Open the menu `name` for `origin`, with `values` on (the menu's defaults when"
       "`None`).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "transient_open")
        (signature "(&mut self, name: &str, origin: BufferId, values: Option<Vec<String>>) -> Result<(), WireError>")))

(operation transient-args
  (doc "The arguments the running command was given by the menu `menu`: those on in it when"
       "one of its keys ran the command, else what it starts with.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "transient_args")
        (signature "(&self, menu: &str) -> Vec<String>")))

(operation transient-suffix-args
  (doc "The arguments the running command was given by the menu `menu` when one of its keys"
       "ran it; `None` when it was run otherwise (`M-x`, a key of its own).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "transient_suffix_args")
        (signature "(&self, menu: &str) -> Option<Vec<String>>")))

(operation ed-message
  (doc "The echo-area message left by the last command, if any.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "message")
        (signature "(&self) -> Option<&str>")))

(operation set-message
  (doc "Show `message` in the echo area and add it to `*Messages*` (decision 0026).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_message")
        (signature "(&mut self, message: impl Into<String>)")))

(operation set-message-unlogged
  (doc "Show `message` in the echo area without adding it to `*Messages*`: what is said"
       "again and again as point moves (the diagnostic at point), as Emacs's eldoc.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_message_unlogged")
        (signature "(&mut self, message: impl Into<String>)")))

(operation exported-places
  (doc "The lines of the export `buffer` that are places, for a package that edits them"
       "(wgrep): `None` unless `buffer` is an export of places.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "exported_places")
        (signature "(&self, buffer: BufferId) -> Option<Vec<ExportedPlace>>")))

(operation set-exported-place-line
  (doc "Say that the place of entry `entry` of the export `buffer` is now line `line`"
       "(counted from 0) of its file or buffer, after an edit moved it.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_exported_place_line")
        (signature "(&mut self, buffer: BufferId, entry: usize, line: usize)")))

(operation is-export
  (doc "Whether `buffer` is an exported list.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "is_export")
        (signature "(&self, buffer: BufferId) -> bool")))

(operation exported-entry-at
  (doc "The entry of the export `buffer` that position `pos` is in, if it is an export.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "exported_entry_at")
        (signature "(&self, buffer: BufferId, pos: usize) -> Option<usize>")))

(operation prompt
  (doc "Open a prompt: make the minibuffer the current buffer and read a string there. With"
       "evil on the minibuffer starts in insert state. Fails if a prompt is already active.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/prompt.rs" "prompt")
        (signature "(&mut self, prompt: Prompt) -> Result<(), WireError>")))

(operation confirm
  (doc "Ask a yes-or-no question in the minibuffer and run `yes` if the answer is yes. `RET`"
       "on an empty input answers no.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/prompt.rs" "confirm")
        (signature "(&mut self, question: &str, yes: impl Fn(&mut Ed<'_>) -> Result<AfterPrompt, WireError> + Send + Sync + 'static) -> Result<(), WireError>")))

(operation register-transient
  (doc "Make `menu` known without a command of its own: one that opens it with"
       "[`Ed::transient_open`] and values of its own.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/prompt.rs" "register_transient")
        (signature "(&mut self, menu: Menu)")))

(operation define-transient
  (doc "Make `menu` known and define the command named after it, which opens it for the"
       "current buffer, documented by `doc` and bound to `bindings` (`(layer, key)`).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/prompt.rs" "define_transient")
        (signature "(&mut self, menu: Menu, doc: &str, source: SourceLoc, bindings: &[(&str, &str)])")))

(section
  (doc "# Prompts and messages: requests of a runtime"
       ""
       "The prompts a Lisp runtime opens and the lines it shows (docs/reference/protocol.md"
       "§7)."))

(operation read-from-minibuffer
  (doc "Open a prompt for the principal whose code reads (version 14, decision 0075;"
       "Emacs's `read-from-minibuffer` and `completing-read`): `prompt`, `initial` text,"
       "`candidates` with their annotations, whether a match is required, the `history`,"
       "`category` and `kind` (`secret`, `file`, `directory`, `char`, version 15), the"
       "`dir` a file is read in and the `default`. Answered with what the owner accepted, or"
       "`quit`, once he has.")
  (args (prompt string) (initial string) (candidates value) (require-match bool)
        (history (or symbol nil)) (category (or symbol nil)) (kind (or symbol nil))
        (dir (or path nil)) (default (or string nil)))
  (returns value)
  (effect local) (decide open-prompt) (answer async) (wire request)
  (rust none "a native package opens a prompt with its handlers, Ed::prompt")
  (dispatch (core read-from-minibuffer "lisp_read"
                  "(&mut self, request: u64, read: LispRead) -> Result<(), WireError>"))
  (since 14))

(operation message
  (doc "Show `text` in the echo area and *Messages* (version 6), or, without `echo`, only in"
       "*Messages* (version 16). A notification.")
  (args (text string) (echo bool))
  (effect local) (decide none) (answer sync) (wire notification)
  (rust none "Ed::set_message, which the binding echo calls")
  (dispatch (ed echo-message "set_message" "(&mut self, message: String)")
            (core log-message "log_message" "(&mut self, text: &str)"))
  (since 6))
