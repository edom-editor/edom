;; mode.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Modes on the wire"))

(operation major-mode
  (doc "The buffer's major mode and the modes it derives from, nearest first (version 13,"
       "decision 0061): `(\"helia-mode\" \"typst-ts-mode\" \"text-mode\" \"fundamental-mode\")`.")
  (returns (list-of string))
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 13))

(section
  (doc "# Modes"
       ""
       "Minor modes (decision 0057) and major modes (decision 0061)."))

(operation mode-on
  (doc "Whether mode `name` is on in `buffer` (a global mode, or `global-NAME`: at all)."
       "`None` when there is no such mode.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "mode_on")
        (signature "(&self, name: &str, buffer: BufferId) -> Option<bool>")))

(operation define-major-mode
  (doc "Define `mode`: its command `NAME` and its hook `NAME-hook`. Defining a mode again"
       "replaces it (the buffers in it keep it). Refused when its parent is not a mode, when"
       "it would derive from itself, or when its name is a command or a minor mode already.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "define_major_mode")
        (signature "(&mut self, mode: MajorMode) -> Result<(), WireError>")))

(operation set-major-mode
  (doc "Turn `buffer` to major mode `name`: the old mode's layers go, the new one's and its"
       "parents' come, the buffer takes the nearest language of the chain, and the hooks run"
       "(each parent's, the farthest first, then the mode's own, then"
       "`after-change-major-mode-hook`). Turning a buffer to the mode it has runs them again,"
       "as Emacs does.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_major_mode")
        (signature "(&mut self, buffer: BufferId, name: &str) -> Result<(), WireError>")))

(operation set-auto-mode
  (doc "Give `buffer` the major mode a file named `path` gets (Emacs's `set-auto-mode`):"
       "`auto-mode-alist`'s first match, else the built-in mode of the language the name"
       "says. For a buffer that shows a file's text without visiting it (a revision's copy)."
       "Returns the mode given, if one was.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_auto_mode")
        (signature "(&mut self, buffer: BufferId, path: &std::path::Path) -> Option<&'static str>")))

(operation buffer-mode-name
  (doc "The kind of `buffer` as a mode line names it, in the way of a major mode: the"
       "language of its file (`Rust`, `Typst`), `Terminal`, `Web` for a web page, `Page` for"
       "a rendered one, `Text` for another file and `Fundamental` for the rest.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "buffer_mode_name")
        (signature "(&self, buffer: BufferId) -> &'static str")))

(operation ed-define-mode
  (doc "Define a minor mode: its command (and `global-NAME`), its setting, its hook and its"
       "entry of `describe-mode`. Defining a mode again replaces it. Refused when its name is"
       "a setting that is not a mode's.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/mode.rs" "define_mode")
        (signature "(&mut self, mode: Mode) -> Result<(), WireError>")))

(operation ed-major-mode
  (doc "The major mode of `buffer`, if it has one.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "major_mode")
        (signature "(&self, buffer: BufferId) -> Option<&'static str>")))

(operation derived-mode-p
  (doc "Whether `buffer`'s major mode is `mode` or derives from it (Emacs's"
       "`derived-mode-p`).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "derived_mode_p")
        (signature "(&self, buffer: BufferId, mode: &str) -> bool")))

(section
  (doc "# Modes: requests of a runtime"
       ""
       "The modes a Lisp runtime defines (docs/reference/protocol.md §7)."))

(operation define-mode
  (doc "Define the minor mode `name` of the asking file (version 11, decision 0057; Lisp's"
       "`define-minor-mode`): its command, setting and hook, `global` or per buffer, its"
       "`lighter` and the keymap `layer` it turns on; `body` when the runtime runs a body"
       "each time it is turned on or off.")
  (args (name symbol) (doc string) (global bool) (lighter (or string nil)) (layer (or symbol nil))
        (source source) (body bool) (init-value bool))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package defines a mode with its handlers, ed-define-mode")
  (dispatch (core define-lisp-mode "define_lisp_mode"
                  "(&mut self, name: &str, doc: &str, global: bool, lighter: Option<&str>, layer: Option<&str>, source: SourceLoc, package: Option<String>, body: bool, init_value: bool) -> Result<(), WireError>"))
  (since 11))

(operation define-derived-mode
  (doc "Define the major mode `name` of the asking file, derived from `parent` (version 13,"
       "decision 0061; Lisp's `define-derived-mode`), shown as `mode-name`.")
  (args (name symbol) (parent (or symbol nil)) (doc string) (mode-name string)
        (layer (or symbol nil)) (source source) (body bool))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package defines a major mode with Ed::define_major_mode")
  (dispatch (core define-lisp-major-mode "define_lisp_major_mode"
                  "(&mut self, name: &str, parent: Option<&str>, doc: &str, mode_name: &str, layer: Option<&str>, source: SourceLoc, package: Option<String>, body: bool) -> Result<(), WireError>"))
  (since 13))
