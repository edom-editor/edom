;; window.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Windows"
       ""
       "Windows, workspaces, popups and the theme."))

(operation selected-window
  (doc "The selected window of the current workspace: the one that shows the current buffer"
       "and whose point is the buffer's point. While a prompt is open it is the window the"
       "prompt was opened from.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "selected_window")
        (signature "(&self) -> WindowId")))

(operation windows
  (doc "The windows of the current workspace in cyclic order: top left to bottom right.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "windows")
        (signature "(&self) -> Vec<WindowId>")))

(operation window-workspace
  (doc "The workspace a window belongs to.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "window_workspace")
        (signature "(&self, window: WindowId) -> Option<NodeId>")))

(operation window-buffer
  (doc "The buffer a window shows.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "window_buffer")
        (signature "(&self, window: WindowId) -> Option<BufferId>")))

(operation buffer-windows
  (doc "The windows of every workspace that show `buffer`.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffer_windows")
        (signature "(&self, buffer: BufferId) -> Vec<WindowId>")))

(operation window-size
  (doc "The text lines and columns a window shows: what the host reported"
       "(`set_window_size`) or, until it has, an estimate from the window's share"
       "of the window area.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "window_size")
        (signature "(&self, window: WindowId) -> Option<(usize, usize)>")))

(operation window-split-axis
  (doc "The axis of the split `window` is directly in: [`Axis::Columns`] when its siblings"
       "are beside it, [`Axis::Rows`] when they are above or below it. `None` for the only"
       "window of its workspace (API 29).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "window_split_axis")
        (signature "(&self, window: WindowId) -> Option<Axis>")))

(operation window-share
  (doc "The share of its frame's window area a window has along `axis`, from 0 to 1: its"
       "width for [`Axis::Columns`], its height for [`Axis::Rows`]. It changes only when the"
       "windows' splits or sizes do, whatever the frame's size (API 29).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (hand "ed/window.rs" "window_share")
        (signature "(&self, window: WindowId, axis: Axis) -> Option<f64>")))

(operation fit-window-to-buffer
  (doc "Emacs's `fit-window-to-buffer`, along `axis`: make `window` as many lines high as"
       "its buffer has lines, or as many columns wide as its widest line plus one, kept"
       "between `min` and `max` lines or columns. The space comes from or goes to the"
       "windows beside it. Returns its lines or columns after. Fails when the window spans"
       "the window area along `axis` (API 29).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "fit_window_to_buffer")
        (signature "(&mut self, window: WindowId, axis: Axis, min: usize, max: usize) -> Result<usize, WireError>")))

(operation display-buffer
  (doc "Emacs's `display-buffer`: show `buffer` as `action` says, in a window of the"
       "starting window's workspace that shows it already, else one split off it on a side"
       "by a size, else another window; select it if the action says. Returns the window"
       "(spec/packages/model.md#R37).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "display_buffer")
        (signature "(&mut self, buffer: BufferId, action: &crate::DisplayAction) -> Result<WindowId, WireError>")))

(operation fit-window-unless-resized
  (doc "[`Ed::fit_window_to_buffer`] along the axis of `window`'s split, between the bounds"
       "`bounds` gives for that axis, its lines and columns and its share, unless the owner"
       "has resized the window since it was last fitted so (R38). Returns whether it was"
       "fitted.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/window.rs" "fit_window_unless_resized")
        (signature "(&mut self, window: WindowId, bounds: impl FnOnce(Axis, (usize, usize), f64) -> (usize, usize)) -> bool")))

(operation window-top-line
  (doc "The first line a window shows, counting from 0.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "window_top_line")
        (signature "(&self, window: WindowId) -> Option<usize>")))

(operation window-end-line
  (doc "The line after the last one a window shows, wrapped rows counted as rows.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "window_end_line")
        (signature "(&self, window: WindowId) -> Option<usize>")))

(operation quit-window
  (doc "Show the buffer the selected window showed before this one, as `quit-window` does"
       "when it buries a buffer. The buffer stays.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "quit_window")
        (signature "(&mut self) -> Result<(), WireError>")))

(operation select-window
  (doc "Select a window: it becomes the window keys act on, its buffer the current buffer"
       "and its point the buffer's point. A window of another workspace makes that workspace"
       "current. Fails while a prompt is open.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "select_window")
        (signature "(&mut self, window: WindowId) -> Result<(), WireError>")))

(operation set-window-buffer
  (doc "Show `buffer` in `window`. For the selected window of the current workspace this is"
       "[`Ed::switch_to_buffer`]; any other window shows the buffer at the buffer's point"
       "and nothing is selected. The buffer must be one the window's workspace offers: its"
       "own, or one that belongs to no workspace.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_window_buffer")
        (signature "(&mut self, window: WindowId, buffer: BufferId) -> Result<(), WireError>")))

(operation windows-after-command
  (doc "Runs after every outermost command and every batch of operations.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "windows_after_command")
        (signature "(&mut self)")))

(operation split-window
  (doc "Split `window`: a new window appears on `side` of it and takes `share` of its space"
       "(half when `None`). The new window shows the same buffer at the same point and"
       "scroll position. It is not selected. Returns the new window. Fails while a prompt is"
       "open and when the window is too small.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "split_window")
        (signature "(&mut self, window: WindowId, side: Direction, share: Option<f64>) -> Result<WindowId, WireError>")))

(operation delete-window
  (doc "Remove `window`. Its space goes to a sibling. If it was selected, the most recently"
       "selected other window of its workspace is. The only window of a workspace cannot be"
       "removed. Fails while a prompt is open.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "delete_window")
        (signature "(&mut self, window: WindowId) -> Result<(), WireError>")))

(operation other-window-for-display
  (doc "The window to show something in \"another window\": the least recently selected"
       "other window, or, when there is only one, a new one made by splitting it the way"
       "`split-window-sensibly` would (below if it is at least 80 lines high, else to the"
       "right if it is at least 160 columns wide, else below). The second value says whether"
       "the window is new.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "other_window_for_display")
        (signature "(&mut self) -> Result<(WindowId, bool), WireError>")))

(operation set-popup
  (doc "Show `popup` for `owner` (`None` takes it away). The popup set last is the one shown.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_popup")
        (signature "(&mut self, owner: &str, popup: Option<Popup>)")))

(operation select-popup-row
  (doc "Highlight row `selected` of `owner`'s popup, keeping its rows.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "select_popup_row")
        (signature "(&mut self, owner: &str, selected: Option<usize>)")))

(operation current-workspace
  (doc "The current workspace: the id of its container node.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "current_workspace")
        (signature "(&self) -> NodeId")))

(operation find-workspace
  (doc "The workspace with this name.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "find_workspace")
        (signature "(&self, name: &str) -> Option<NodeId>")))

(operation workspace-index
  (doc "A workspace's place in the row (`workspaces`), counting from 0.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "workspace_index")
        (signature "(&self, id: NodeId) -> Option<usize>")))

(operation buffer-workspace
  (doc "The workspace a node belongs to: the one whose container it is or is below. `None`"
       "for the minibuffer and for nodes a host created outside the workspaces.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffer_workspace")
        (signature "(&self, node: NodeId) -> Option<NodeId>")))

(operation workspace-buffers
  (doc "The buffers below a workspace's node, in creation order.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "workspace_buffers")
        (signature "(&self, id: NodeId) -> Vec<BufferId>")))

(operation workspace-has-waiting-terminal
  (doc "Whether any terminal of `workspace` is waiting for the owner"
       "([`Ed::terminal_waiting`]).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "workspace_has_waiting_terminal")
        (signature "(&self, workspace: NodeId) -> bool")))

(operation theme-summary
  (doc "The name of the theme chosen, or `auto`: the setting `theme`."
       "What a theme is, in a line: its kind, whether it is the one chosen, and its"
       "description; for `auto`, the two it follows. What the marginalia package shows beside"
       "a theme (decision 0058). `None` for no theme of that name.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "theme_summary")
        (signature "(&self, name: &str) -> Option<String>")))

(operation faces
  (doc "Every face, as the current theme draws it: the core's (the syntax faces, those of"
       "diffs and of section lists), then the packages' and the Lisp's.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "faces")
        (signature "(&self) -> Vec<FaceInfo>")))

(operation define-mode-line-segment
  (doc "Define a segment of the mode line for this package (decision 0150): `name`, unique;"
       "its `place`; `order` among the segments of its place, lower first; `priority`, how"
       "long it stays in a narrow window, lower going first (the version control branch 20,"
       "the project 30, most of the right end 40, diagnostics 110); and `show`, what it shows"
       "for a buffer, asked each frame, so it reads what the package keeps and does no I/O."
       "It goes when the package is disabled.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/window.rs" "define_mode_line_segment")
        (signature "(&mut self, name: &'static str, place: crate::mode_line::SegmentPlace, order: i32, priority: i32, show: crate::mode_line::SegmentFn)")))

(operation ed-define-face
  (doc "Define a face for this package (Emacs's `defface`, decision 0149): a name the `face`"
       "text property may take, its colours relative to the theme and the face it inherits"
       "from. Call it in `enable`; the face goes when the package is disabled.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "define_face")
        (signature "(&mut self, spec: FaceSpec) -> Result<(), WireError>")))

(operation face
  (doc "The face named `name`, if there is one.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "face")
        (signature "(&self, name: &str) -> Option<FaceInfo>")))

(section
  (doc "# Faces: requests of a runtime"
       ""
       "The faces a Lisp runtime defines (docs/reference/protocol.md §7)."))

(operation define-face
  (doc "Define face `name` of the asking package (version 18, decision 0149; Emacs's"
       "`defface`): the face it inherits from, its colours for a light and a dark theme, and"
       "whether it is italic or bold.")
  (args (name symbol) (doc string) (inherit (or symbol nil)) (foreground (list-of string))
        (background (list-of string)) (italic (or bool nil)) (bold (or bool nil)))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package defines a face with ed-define-face")
  (dispatch (core define-lisp-face "lisp_define_face"
                  "(&mut self, spec: FaceSpec, package: Option<String>) -> Result<(), WireError>"))
  (since 18))
