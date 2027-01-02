;; text.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Text on the wire"
       ""
       "The queries about a buffer's text and the operations of a batch that change it"
       "(docs/reference/protocol.md §7 `query`, `ops`)."))

(operation buffer-substring
  (doc "The text of the buffer from `start` to `end`, without its properties.")
  (args (start position) (end position))
  (returns string)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 1))

(operation point
  (doc "Point of the buffer.")
  (returns position)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 1))

(operation point-max
  (doc "The end of the buffer's text: its length.")
  (returns position)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 1))

(operation char-after
  (doc "The character at `pos` as its Unicode scalar value, or `()` at the end of the buffer.")
  (args (pos position))
  (returns (or int nil))
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 1))

(operation rev
  (doc "The buffer's revision.")
  (returns size)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 2))

(operation text-property
  (doc "The value of text property `name` at `pos`, or `()`.")
  (args (pos position) (name string))
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 2))

(operation region
  (doc "The region (version 15, decision 0095): `(START END)`, the selection of evil's"
       "visual state in the buffer, or `()` when there is none (Emacs's `region-beginning`"
       "and `region-end`, `use-region-p`).")
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 15))

(operation search
  (doc "An Emacs regular expression searched for in the buffer's text (version 17, decision"
       "0139): forward from `from` to `bound` (the end without one), or backward from `from`"
       "to `bound` (the start without one), the match not reaching past `from`; case folded"
       "as the buffer's `case-fold-search` says. `(START END G1-START G1-END ...)` of the"
       "match, a group that did not match `() ()`, or `()` for none.")
  (args (regexp string) (from position) (bound (or position nil)) (backward bool))
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 17))

(operation looking-at
  (doc "Whether `regexp` matches at `pos` (version 17, Emacs's `looking-at`): the match's"
       "groups as [`Query::Search`] answers them, or `()`.")
  (args (regexp string) (pos position))
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 17))

(operation looking-back
  (doc "Whether a match of `regexp` ends at `pos`, starting at `limit` or after (version 17,"
       "Emacs's `looking-back`): the groups, or `()`.")
  (args (regexp string) (pos position) (limit position))
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 17))

(operation forward-line
  (doc "Emacs's `forward-line` from `pos` (version 17): `(POSITION SHORTAGE)`.")
  (args (pos position) (n int))
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 17))

(operation line-end
  (doc "The end of the line `pos` is on, before its newline (version 17).")
  (args (pos position))
  (returns position)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 17))

(operation line-number
  (doc "The number of the line `pos` is on, from 1 (version 17, Emacs's"
       "`line-number-at-pos`).")
  (args (pos position))
  (returns size)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 17))

(operation count-lines
  (doc "Emacs's `count-lines` of the range (version 17).")
  (args (start position) (end position))
  (returns size)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 17))

(operation overlay
  (doc "Where overlay `id` of the runtime's is in the buffer now, `(START END)`, or `()`"
       "when it is gone (version 17).")
  (args (id overlay))
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 17))

(operation insert
  (doc "Insert `text` at `pos`. Point moves as a marker that advances on insertion does.")
  (args (pos position) (text string))
  (returns nil)
  (effect reversible) (decide batch) (answer sync) (wire op)
  (rust none "Rust applies every operation of a batch with Ed::apply_ops")
  (since 1))

(operation delete
  (doc "Delete `[start, end)`.")
  (args (start position) (end position))
  (returns nil)
  (effect reversible) (decide batch) (answer sync) (wire op)
  (rust none "Rust applies every operation of a batch with Ed::apply_ops")
  (since 1))

(operation set-point
  (doc "Move point.")
  (args (pos position))
  (returns nil)
  (effect local) (decide batch) (answer sync) (wire op)
  (rust none "Rust applies every operation of a batch with Ed::apply_ops")
  (since 1))

(operation set-prop
  (doc "Set text property `name` of `[start, end)` to `value`; a `value` of `()`"
       "([`Value::nil`]) removes the property.")
  (args (start position) (end position) (name string) (value value))
  (returns nil)
  (effect reversible) (decide batch) (answer sync) (wire op)
  (rust none "Rust applies every operation of a batch with Ed::apply_ops")
  (since 1))

(section
  (doc "# Text"
       ""
       "A buffer's text and point, edits through the transaction log, ranges, the kill ring and input"
       "methods."))

(operation ed-text
  (doc "Text of the current buffer.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "text")
        (signature "(&self) -> String")))

(operation ed-point
  (doc "Point of the current buffer.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "point")
        (signature "(&self) -> usize")))

(operation ed-set-point
  (doc "Move point of `buffer`. Not an undoable change (effect class `local`).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_point")
        (signature "(&mut self, buffer: BufferId, pos: usize) -> Result<(), WireError>")))

(operation replace-buffer-text
  (doc "Replace the whole text of `buffer` (read-only or not) and put point at `point`,"
       "clamped: for buffers a feature writes itself, such as a log or a listing. Not a"
       "transaction of the undo log, as such buffers keep no undo.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "replace_buffer_text")
        (signature "(&mut self, buffer: BufferId, text: &str, point: usize)")))

(operation apply-ops
  (doc "Apply a batch atomically as one transaction (docs/reference/protocol.md §7 `ops`). Transactions"
       "sharing an `invoke` id, and all edits made by one native command, form one undo step."
       "Returns the buffer's new revision.")
  (effect reversible) (decide none) (answer sync) (wire none)
  (rust (forward "apply_ops")
        (signature "(&mut self, buffer: BufferId, ops: &[Op], source: TxnSource, invoke: Option<InvokeId>) -> Result<u64, WireError>")))

(operation edit
  (doc "Run `f` against `buffer` as one transaction. If `f` fails, everything it did is rolled"
       "back and nothing is logged.")
  (effect reversible) (decide none) (answer sync) (wire none)
  (rust (hand "ed/text.rs" "edit")
        (signature "<R>(&mut self, buffer: BufferId, source: TxnSource, invoke: Option<InvokeId>, f: impl FnOnce(&mut Recorder<'_>) -> Result<R, WireError>) -> Result<(R, u64), WireError>")))

(operation query
  (doc "Answer a protocol query (docs/reference/protocol.md §7 `query`).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "query")
        (signature "(&mut self, buffer: BufferId, query: &Query) -> Result<Value, WireError>")))

(operation ed-position
  (doc "Where point of the current buffer is in the tree.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "position")
        (signature "(&self) -> Position")))

(operation add-range
  (doc "Add a range `[start, end)` of `buffer` (clamped) owned by `owner`, drawn with `face`.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "add_range")
        (signature "(&mut self, buffer: BufferId, start: usize, end: usize, owner: &str, face: Option<&str>, value: Value) -> Result<RangeId, WireError>")))

(operation set-range-after
  (doc "Draw `after` right after range `id` of `buffer` (or nothing, with `None`). Returns"
       "whether there is such a range.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_range_after")
        (signature "(&mut self, buffer: BufferId, id: RangeId, after: Option<&str>) -> bool")))

(operation remove-range
  (doc "Remove range `id` of `buffer`. Returns whether there was one.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "remove_range")
        (signature "(&mut self, buffer: BufferId, id: RangeId) -> bool")))

(operation clear-ranges
  (doc "Remove every range of `buffer` that `owner` made.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "clear_ranges")
        (signature "(&mut self, buffer: BufferId, owner: &str)")))

(operation text-snapshot
  (doc "What `buffer`'s text is now and whether it is modified, to put back with"
       "[`Ed::restore_text`] (spec/packages/model.md#R49).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "text_snapshot")
        (signature "(&self, buffer: BufferId) -> Option<TextSnapshot>")))

(operation restore-text
  (doc "Put `buffer`'s text back as `snapshot` had it, one transaction of `source` replacing"
       "only what differs, unmodified again if it was (R49): a change across buffers that"
       "failed in one is taken back so from the others.")
  (effect reversible) (decide none) (answer sync) (wire none)
  (rust (forward "restore_text")
        (signature "(&mut self, buffer: BufferId, snapshot: &TextSnapshot, source: TxnSource) -> Result<(), WireError>")))

(operation replace-buffer-contents
  (doc "Emacs's `replace-buffer-contents`: make `buffer`'s text `text` as one transaction of"
       "`source`, replacing only the part between the common prefix and suffix, point and"
       "the windows' places kept by line and column there. Returns whether anything changed.")
  (effect reversible) (decide none) (answer sync) (wire none)
  (rust (forward "replace_buffer_contents")
        (signature "(&mut self, buffer: BufferId, text: &str, source: TxnSource) -> Result<bool, WireError>")))

(operation replace-ranges-of
  (doc "Make `owner`'s ranges of `buffer` exactly `ranges`, removing and adding only what"
       "differs (spec/packages/model.md#R39).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "replace_ranges_of")
        (signature "(&mut self, buffer: BufferId, owner: &str, ranges: Vec<crate::diagnostics::RangeSpec>)")))

(operation set-diagnostics
  (doc "Make `owner`'s diagnostics of `buffer` these: ranges drawn with their severity's"
       "face, valued `(SEVERITY MESSAGE)`, their errors and warnings counted (R40).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_diagnostics")
        (signature "(&mut self, buffer: BufferId, owner: &str, diagnostics: Vec<crate::diagnostics::Diagnostic>)")))

(operation clear-diagnostics
  (doc "Take away `owner`'s diagnostics of `buffer`, ranges and counts.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "clear_diagnostics")
        (signature "(&mut self, buffer: BufferId, owner: &str)")))

(operation diagnostics-of
  (doc "`owner`'s diagnostics of `buffer` where the edits since have moved them, in order.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "diagnostics_of")
        (signature "(&self, buffer: BufferId, owner: &str) -> Vec<crate::diagnostics::Diagnostic>")))

(operation diagnostic-counts
  (doc "The errors and warnings `owner` last reported for `buffer`.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "diagnostic_counts")
        (signature "(&self, buffer: BufferId, owner: &str) -> (usize, usize)")))

(operation next-diagnostic
  (doc "The diagnostic `flymake-goto-next-error` moves to from `pos`, wrapping (R41).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "next_diagnostic")
        (signature "(&self, buffer: BufferId, owner: &str, pos: usize, forward: bool) -> Option<crate::diagnostics::Diagnostic>")))

(operation set-locations
  (doc "Make `owner`'s location list `items`, before its first, and the list `next-error`"
       "uses (spec/packages/model.md#R42).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_locations")
        (signature "(&mut self, owner: &str, items: Vec<crate::diagnostics::Location>)")))

(operation clear-locations
  (doc "Take `owner`'s location list away.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "clear_locations")
        (signature "(&mut self, owner: &str)")))

(operation has-locations
  (doc "Whether `owner` has a location list.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "has_locations")
        (signature "(&self, owner: &str) -> bool")))

(operation locations
  (doc "`owner`'s location list.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "locations")
        (signature "(&self, owner: &str) -> &[crate::diagnostics::Location]")))

(operation set-location-at
  (doc "Note that location `n` of `owner`'s list was visited.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_location_at")
        (signature "(&mut self, owner: &str, n: usize)")))

(operation next-location
  (doc "Move `owner`'s list on (or back) to its next error, or next location when it has no"
       "errors, without wrapping (R43); its number and the location, `None` past the end.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "next_location")
        (signature "(&mut self, owner: &str, forward: bool) -> Option<(usize, crate::diagnostics::Location)>")))

(operation visit-location
  (doc "Go to `location` and say its message (R44).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "visit_location")
        (signature "(&mut self, location: &crate::diagnostics::Location) -> Result<(), WireError>")))

(operation ranges
  (doc "The ranges of `buffer`, in the order they were added.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "ranges")
        (signature "(&self, buffer: BufferId) -> &[TextRange]")))

(operation ranges-at
  (doc "The ranges of `buffer` that hold `pos`: start at or before it and end after it, or"
       "are empty at it.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "ranges_at")
        (signature "(&self, buffer: BufferId, pos: usize) -> Vec<&TextRange>")))

(operation journal-start
  (doc "Start keeping an edit journal for `buffer` (or keep the one there is).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "journal_start")
        (signature "(&mut self, buffer: BufferId)")))

(operation journal-stop
  (doc "Stop keeping it.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "journal_stop")
        (signature "(&mut self, buffer: BufferId)")))

(operation journal-take
  (doc "What the journal of `buffer` holds, which is emptied. `None` without a journal.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "journal_take")
        (signature "(&mut self, buffer: BufferId) -> Option<JournalTake>")))

(operation kill-ring
  (doc "Killed text, oldest first.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "kill_ring")
        (signature "(&self) -> &[String]")))

(operation kill-new
  (doc "Put `text` on the kill ring, newest, as a command that copies something does"
       "(`kill-new`).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "kill_new")
        (signature "(&mut self, text: String)")))

(operation copy-files-to-clipboard
  (doc "Put the files and directories at `paths` (absolute, on this machine) on the system"
       "clipboard as files, as the Finder's Copy does, and say so. The kill ring is not"
       "changed. Refused when one does not exist, and for any principal but the owner.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "copy_files_to_clipboard")
        (signature "(&mut self, paths: &[PathBuf]) -> Result<(), WireError>")))

(operation selection
  (doc "The visual selection in the current buffer, if that buffer is in visual state.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "selection")
        (signature "(&self) -> Option<Selection>")))

(operation define-input-method
  (doc "Define input method `name` for this package (decision 0152): `title` is what the mode"
       "line shows while it is on, `about` a line on what it is, `parent` the method whose"
       "translations it takes in too (read first, its pairs lent to the source), and `source`"
       "makes, on the editor's thread, what reads its table on a thread of its own as this"
       "package. The method goes when the package is disabled.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/text.rs" "define_input_method")
        (signature "(&mut self, name: &'static str, title: &'static str, about: &'static str, parent: Option<InputMethod>, source: crate::input_method::SourceFn) -> InputMethod")))

(operation input-method-named
  (doc "The method named `name` (any case), if one is defined.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "input_method_named")
        (signature "(&self, name: &str) -> Option<InputMethod>")))

(operation activate-input-method
  (doc "Turn `method` on in `buffer` (in place of the one that was on). Starts reading the"
       "tables if they are not read and autoload is on.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "activate_input_method")
        (signature "(&mut self, buffer: BufferId, method: InputMethod) -> Result<(), WireError>")))

(operation now
  (doc "The editor's clock: seconds since the Unix epoch. Undo steps are stamped with it.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "now")
        (signature "(&self) -> u64")))

(operation kill-ring-entry
  (doc "The entry of the kill ring that `line` of `yank-from-kill-ring`'s prompt stands"
       "for, with when and how it came there, for an annotator (marginalia's).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "kill_ring_entry")
        (signature "(&self, line: &str) -> Option<KillEntry>")))

(section
  (doc "# Text: requests of a runtime"
       ""
       "The batch a Lisp runtime sends (docs/reference/protocol.md §7 `ops`); each query is"
       "an operation of its own above, answered through `Editor::query_mut` (decision 0189)."))

(operation ops
  (doc "Apply `ops` to `buffer` atomically, as one transaction of the Lisp's (version 1):"
       "held to the effect class of the command whose invoke sent it when there is one,"
       "refused when `base` is not the buffer's revision. Answered `(REV (NODE ...))`, the"
       "new revision and the nodes the batch inserted.")
  (args (buffer buffer) (base (or size nil)) (ops (list-of op)))
  (returns value)
  (effect reversible) (decide batch) (answer sync) (wire request)
  (rust none "a native package edits with Ed::apply_ops and Ed::edit, which take no base")
  (dispatch (core apply-batch "apply_batch"
                  "(&mut self, buffer: BufferId, ops: &[Op], source: TxnSource, invoke: Option<InvokeId>, base: Option<u64>) -> Result<Batch, WireError>")
            (core apply-batch-as "apply_batch_as"
                  "(&mut self, held: (&str, Effect), buffer: BufferId, ops: &[Op], source: TxnSource, invoke: Option<InvokeId>, base: Option<u64>) -> Result<Batch, WireError>"))
  (since 1))
