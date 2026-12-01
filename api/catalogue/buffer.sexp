;; buffer.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Buffers on the wire"))

(operation buffers
  (doc "Every buffer, as `(ID \"name\")` pairs in creation order.")
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 3))

(section
  (doc "# Buffers"
       ""
       "Buffers and the tree that holds them."))

(operation current-buffer
  (doc "The current buffer: the one keys act on.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "current_buffer")
        (signature "(&self) -> BufferId")))

(operation main-buffer
  (doc "The buffer a window shows as its main text: the current buffer, or, while a prompt is"
       "active, the buffer the prompt was opened from.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "main_buffer")
        (signature "(&self) -> BufferId")))

(operation buffer
  (doc "The buffer `id`, if there is one.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffer")
        (signature "(&self, id: BufferId) -> Option<&Buffer>")))

(operation buf
  (doc "The buffer `id`, or the error `unknown-buffer`.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buf")
        (signature "(&self, id: BufferId) -> Result<&Buffer, WireError>")))

(operation ed-buffers
  (doc "Ids of all text buffers, in creation order.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffers")
        (signature "(&self) -> Vec<BufferId>")))

(operation buffer-name
  (doc "A buffer's name: the one it was created with, or, for a buffer that visits a file,"
       "the file's name, made unique among the buffers ([`Ed::buffer_file`]).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffer_name")
        (signature "(&self, id: BufferId) -> Option<&str>")))

(operation find-buffer
  (doc "The first buffer with this name.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "find_buffer")
        (signature "(&self, name: &str) -> Option<BufferId>")))

(operation ed-create-buffer
  (doc "Create an empty text buffer in the current workspace. It does not become current.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "create_buffer")
        (signature "(&mut self, name: &str) -> BufferId")))

(operation create-text-node
  (doc "Create a text buffer under `parent` that starts with `text`. The text is what the"
       "node is created with: it is not a transaction and undo cannot remove it.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "create_text_node")
        (signature "(&mut self, parent: NodeId, name: &str, text: &str) -> Result<BufferId, WireError>")))

(operation rename-node
  (doc "Rename node `id`; a buffer's document element takes the buffer's name too.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "rename_node")
        (signature "(&mut self, id: NodeId, name: &str)")))

(operation switch-to-buffer
  (doc "Make `id` the current buffer: the one keys act on. A buffer of another workspace"
       "makes that workspace current too. While a prompt is active the minibuffer stays"
       "current and this fails; the minibuffer itself becomes current only through"
       "[`Ed::prompt`].")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "switch_to_buffer")
        (signature "(&mut self, id: BufferId) -> Result<(), WireError>")))

(operation last-buffer
  (doc "The buffer that was in use before the current one in the current workspace, if the"
       "workspace has another buffer.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "last_buffer")
        (signature "(&self) -> Option<BufferId>")))

(operation remove-buffer
  (doc "Remove a text buffer from the tree. See `remove_node`.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "remove_buffer")
        (signature "(&mut self, id: BufferId) -> Result<(), WireError>")))

(operation set-buffer-read-only
  (doc "Make a buffer refuse edits, or accept them again. A refused edit fails with the"
       "error kind [`edom_core::READ_ONLY`] and changes nothing; point still moves.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_buffer_read_only")
        (signature "(&mut self, id: BufferId, on: bool) -> Result<(), WireError>")))

(operation set-buffer-owner-edits-only
  (doc "Take only the owner's edits in a buffer (`on`), or anyone's again: for text a"
       "program runs or writes back (a rebase's list, an editable export). An edit another"
       "principal makes (a guarded package, remote control) fails with `effect-denied` and"
       "changes nothing (spec/security/principals.md#R44).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_buffer_owner_edits_only")
        (signature "(&mut self, id: BufferId, on: bool) -> Result<(), WireError>")))

(operation mark-saved
  (doc "Record that the buffer's content is what its file holds.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "mark_saved")
        (signature "(&mut self, id: BufferId)")))

(operation tree
  (doc "The node tree. Buffers are its text nodes.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "tree")
        (signature "(&self) -> &Tree")))

(operation tree-buffers
  (doc "Every buffer of the tree, in tree order.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "tree_buffers")
        (signature "(&self) -> impl Iterator<Item = &edom_core::Buffer>")))

(operation buffer-by-qualified-name
  (doc "The buffer called `name` among the buffers of all workspaces (`workspace/buffer`, or"
       "the name alone for one in no workspace), as the prompt of every workspace's buffers"
       "names them.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffer_by_qualified_name")
        (signature "(&self, name: &str) -> Option<BufferId>")))

(operation set-buffer-language
  (doc "Highlight buffer `id` as `language`, or not at all with `None`. Its tree is parsed"
       "at the next `update_syntax`.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_buffer_language")
        (signature "(&mut self, id: BufferId, language: Option<edom_core::edom_syntax::Language>) -> Result<(), WireError>")))

(operation is-terminal
  (doc "Whether `buffer` is a terminal.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "is_terminal")
        (signature "(&self, buffer: BufferId) -> bool")))

(operation is-web-page
  (doc "Whether `buffer` shows a page that the host's web view draws.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "is_web_page")
        (signature "(&self, buffer: BufferId) -> bool")))

(operation is-rendered
  (doc "Whether `buffer` shows a rendered form rather than its own text.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "is_rendered")
        (signature "(&self, buffer: BufferId) -> bool")))

(operation terminal-waiting
  (doc "Whether the program of terminal `buffer` is waiting for the owner, and since when:"
       "it rang the bell while `claude` or `opencode` (the escape programs,"
       "`set_terminal_escape_programs`) was in the foreground, or asked for a"
       "desktop notification (OSC 9, OSC 777). It stops when a key goes to the terminal.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "terminal_waiting")
        (signature "(&self, buffer: BufferId) -> Option<Instant>")))

(operation forget-buffer-undo
  (doc "Forget the undo history of `buffer`: a buffer a package writes as a whole again"
       "(a list made editable as text, and back) starts with nothing to undo.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "forget_buffer_undo")
        (signature "(&mut self, buffer: BufferId)")))

(operation set-buffer-unsaved-work
  (doc "Name `buffer`'s text unsaved work though it visits no file (a commit message being"
       "written): while it is modified (changed since it was made, or since"
       "[`Buffer::set_saved_state`] last marked it), `kill-buffer`, closing its workspace"
       "and quitting edom ask about it as about a file's buffer"
       "(spec/core/files.md#R83).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_buffer_unsaved_work")
        (signature "(&mut self, buffer: BufferId, on: bool) -> Result<(), WireError>")))

(operation set-buffer-auto-save-name
  (doc "Auto-save `buffer`, which visits no file, under `name` (one file name) as a file's"
       "buffer is auto-saved, from its next change on; the kept text goes when the buffer is"
       "killed. `None` stops it (spec/packages/vc.md#R61).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_buffer_auto_save_name")
        (signature "(&mut self, buffer: BufferId, name: Option<String>) -> Result<(), WireError>")))

(operation auto-saved-text
  (doc "The text an earlier run kept under auto-save name `name` and never finished with.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "auto_saved_text")
        (signature "(&self, name: &str) -> Option<String>")))

(operation auto-saved-text-forget
  (doc "Remove the text kept under auto-save name `name`.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "auto_saved_text_forget")
        (signature "(&mut self, name: &str)")))

(operation draw-buffer
  (doc "Draw `buffer`, a buffer the package draws itself (a listing, a log, a reader), with"
       "`draw`, outside the transaction log: such buffers keep no undo. The projections and"
       "the windows showing it are brought up to date after. `None` when there is no such"
       "buffer. Text the owner edits goes through transactions ([`Ed::apply_ops`],"
       "[`Ed::edit`]) instead. A draw that changes the text forgets the buffer's undo"
       "history, whose steps would no longer fit it (spec/core/transactions.md#R50).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/buffer.rs" "draw_buffer")
        (signature "<R>(&mut self, buffer: BufferId, draw: impl FnOnce(&mut Buffer) -> R) -> Option<R>")))

(operation set-drawn-point
  (doc "Move point of `buffer`, a buffer the package draws itself, to `pos` (clamped), outside"
       "the transaction log, as [`Ed::draw_buffer`] changes it. `false` when there is no such"
       "buffer.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/buffer.rs" "set_drawn_point")
        (signature "(&mut self, buffer: BufferId, pos: usize) -> bool")))

(section
  (doc "# Tabulated lists and editing as text"
       ""
       "A buffer of rows in columns (`tabulated-list-mode`, [`crate::tabulated`]), and a"
       "buffer the package writes made editable for a while (wdired's shape,"
       "[`crate::edit_as_text`])."))

(operation tabulated-list-print
  (doc "`tabulated-list-print`: write `list` into `buffer`, a buffer the package draws, and"
       "keep it with the buffer (spec/packages/model.md R54 to R57).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "tabulated_list_print")
        (signature "(&mut self, buffer: BufferId, list: crate::tabulated::TabulatedList, point: crate::tabulated::PrintPoint) -> Result<(), WireError>")))

(operation tabulated-list
  (doc "The list printed in `buffer`, if one is.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "tabulated_list")
        (signature "(&self, buffer: BufferId) -> Option<&crate::tabulated::TabulatedList>")))

(operation tabulated-list-row
  (doc "What line `line` of `buffer`'s list is.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "tabulated_list_row")
        (signature "(&self, buffer: BufferId, line: usize) -> Option<crate::tabulated::Row>")))

(operation tabulated-list-entry
  (doc "The entry of the row point is on.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "tabulated_list_entry")
        (signature "(&self, buffer: BufferId) -> Option<&crate::tabulated::Entry>")))

(operation tabulated-list-get-id
  (doc "`tabulated-list-get-id`.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "tabulated_list_get_id")
        (signature "(&self, buffer: BufferId) -> Option<String>")))

(operation tabulated-list-cell
  (doc "The column point is in and the text of the entry's cell there.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "tabulated_list_cell")
        (signature "(&self, buffer: BufferId) -> Option<(usize, String)>")))

(operation tabulated-list-sort
  (doc "`tabulated-list-sort` by the column at point: its name and whether reversed.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "tabulated_list_sort")
        (signature "(&mut self, buffer: BufferId) -> Result<(String, bool), WireError>")))

(operation tabulated-list-fold
  (doc "Fold the group point is in, or show it again.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "tabulated_list_fold")
        (signature "(&mut self, buffer: BufferId) -> Result<(), WireError>")))

(operation edit-as-text
  (doc "Make `buffer` editable as text for a while (spec/packages/model.md R59).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "edit_as_text")
        (signature "(&mut self, buffer: BufferId, session: crate::edit_as_text::EditSession) -> Result<(), WireError>")))

(operation editing-as-text
  (doc "Whether `buffer` is being edited as text.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "editing_as_text")
        (signature "(&self, buffer: BufferId) -> bool")))

(operation edit-as-text-end
  (doc "End `buffer`'s session: read-only again with the view's keys (R60).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "edit_as_text_end")
        (signature "(&mut self, buffer: BufferId) -> Result<(), WireError>")))

(section
  (doc "# Changes across buffers"))

(operation edit-group
  (doc "Run `f` as one change across buffers (Emacs's `atomic-change-group`, across them):"
       "its edits are one undo step in each buffer, and if it fails every buffer it changed"
       "gets its text and saved state back (spec/packages/model.md R62, R63).")
  (effect reversible) (decide none) (answer async) (wire none)
  (rust (hand "ed/buffer.rs" "edit_group")
        (signature "<R>(&mut self, source: TxnSource, f: impl FnOnce(&mut Ed<'_>) -> Result<R, WireError>) -> Result<R, WireError>")))

(section
  (doc "# Buffers: requests of a runtime"
       ""
       "The buffers a Lisp runtime makes (docs/reference/protocol.md §7)."))

(operation create-buffer
  (doc "Make a buffer named `name` (made unique) holding `text` (version 3), shown in the"
       "selected window when `show`. Answered `(BUFFER NAME)`.")
  (args (name string) (text string) (show bool))
  (returns value)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package makes a buffer with ed-create-buffer")
  (dispatch (core create-named-buffer "create_named_buffer"
                  "(&mut self, name: &str, text: &str, show: bool) -> Result<(BufferId, String), WireError>"))
  (since 3))
