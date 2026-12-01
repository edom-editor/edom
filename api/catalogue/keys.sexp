;; keys.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# Keys"
       ""
       "Keymap layers and bindings outside a command's own `.keys(..)`, and evil's states."))

(operation define-layer
  (doc "Create a keymap layer with the given precedence (higher wins; `global` is 0, per-buffer"
       "layers are 100). A new layer is enabled nowhere. If the layer exists, only its"
       "precedence changes.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "define_layer")
        (signature "(&mut self, name: &str, precedence: i32)")))

(operation alias-layer
  (doc "Make `alias` another name of layer `layer` wherever a layer is named (decision 0125):"
       "Emacs's name of the package's keymap (`dired-mode-map`) for the layer it binds in"
       "(`dired`), so that the owner's `(keymap-set dired-mode-map \"h\" ...)` and"
       "`\"dired-mode-map/normal\"` bind there.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "alias_layer")
        (signature "(&mut self, alias: &str, layer: &str)")))

(operation set-layer-enabled-in
  (doc "Enable or disable a layer in one buffer.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "set_layer_enabled_in")
        (signature "(&mut self, layer: &str, buffer: BufferId, on: bool) -> Result<(), WireError>")))

(operation pending-keys
  (doc "Keys typed so far that form an incomplete sequence.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "pending_keys")
        (signature "(&self) -> &[KeyChord]")))

(operation evil-enabled
  (doc "Whether evil is on.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "evil_enabled")
        (signature "(&self) -> bool")))

(operation evil-state
  (doc "The modal state of the current buffer, or `None` when evil is off. While a prompt is"
       "open the current buffer is the minibuffer.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "evil_state")
        (signature "(&self) -> Option<EvilState>")))

(operation evil-set-state
  (doc "Put the current buffer in evil's `state`.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "evil_set_state")
        (signature "(&mut self, state: EvilState)")))

(operation evil-set-state-of
  (doc "Put `buffer`, which need not be current, in `state`.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "evil_set_state_of")
        (signature "(&mut self, buffer: BufferId, state: EvilState)")))

(operation evil-declare-repeat
  (doc "Declare how evil's `.` repeats `command` (evil's `evil-declare-change-repeat` and"
       "`evil-declare-ignore-repeat`): by its keys (the default), in insert state by what it"
       "changed around point (a completion's acceptance), or not at all (a request for"
       "completions, a move through them).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "evil_declare_repeat")
        (signature "(&mut self, command: &str, repeat: crate::evil::RepeatType)")))

(operation keys
  (doc "Bind each `(key, command)` of `bindings` in `layer` (keys as `\"C-c u\"`), as Emacs's"
       "`keymap-set`: the way to bind keys outside a command's own `.keys(..)`. A key"
       "written `\"<remap> <kill-line>\"` (or `\"[remap kill-line]\"`) remaps the command: where"
       "the layer applies, keys that would run `kill-line` run `command` (decision 0100). A"
       "binding is taken back when the package is disabled. Stops at the first key that does"
       "not parse or layer that is not defined.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/keys.rs" "keys")
        (signature "(&mut self, layer: &str, bindings: &[(&str, &str)]) -> Result<(), WireError>")))

(operation ed-unbind-key
  (doc "Take the binding of exactly `key` away from `layer`, as Emacs's `keymap-unset`, so"
       "that what is under it applies (a lower layer's binding, or nothing); a remapping"
       "(`\"<remap> <kill-line>\"`) too. Returns whether there was one. What a package took"
       "away is bound again when it is disabled, unless something else was bound there"
       "since. To make a key do nothing, bind it to `ignore` instead.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "unbind_key")
        (signature "(&mut self, layer: &str, key: &str) -> Result<bool, WireError>")
        (core "unbind_key_str")))

(operation bind-keymap
  (doc "Bind `key` in `layer` to the layer `keymap` as a prefix: the keys after it are"
       "looked up in `keymap`'s bindings, as Emacs binds a key to a keymap"
       "(`(keymap-set global-map \"C-c p\" my-prefix-map)`, decision 0100). `keymap` is"
       "usually a layer the package defines and enables nowhere; it need not exist yet."
       "Binding through the key (`\"C-c p f\"`) binds in `keymap`. Taken back when the"
       "package is disabled.")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (hand "ed/keys.rs" "bind_keymap")
        (signature "(&mut self, layer: &str, key: &str, keymap: &str) -> Result<(), WireError>")))

(operation command-remapping
  (doc "What `command` is remapped to in `buffer` and the layer that remaps it: Emacs's"
       "`command-remapping`.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "command_remapping")
        (signature "(&self, command: &str, buffer: BufferId) -> Option<(String, String)>")))

(section
  (doc "# Keys: requests of a runtime"
       ""
       "The bindings a Lisp runtime makes (docs/reference/protocol.md §7), kept apart from"
       "edom's own so that `reload-init` can put a layer back as it was (decision 0035)."))

(operation bind-key
  (doc "Bind `key` in keymap `layer` to `command` (version 1; Emacs's `keymap-set`), with"
       "which-key's `label`.")
  (args (layer symbol) (key string) (command symbol) (label (or string nil)))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package binds with Ed::keys and a command's keys")
  (dispatch (core bind-lisp-key "bind_key_from_lisp"
                  "(&mut self, layer: &str, key: &str, command: &str, label: Option<&str>) -> Result<(), WireError>"))
  (since 1))

(operation unbind-key
  (doc "Take the binding of exactly `key` away from `layer` (version 8; Emacs's"
       "`keymap-unset`), and its which-key name. Answered whether there was one.")
  (args (layer symbol) (key string))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package unbinds with ed-unbind-key, whose bindings are not the Lisp's")
  (dispatch (core unbind-lisp-key "unbind_key_from_lisp"
                  "(&mut self, layer: &str, key: &str) -> Result<bool, WireError>"))
  (since 8))

(operation label-key
  (doc "Name the prefix `key` in `layer` for which-key (version 6), or take its name away.")
  (args (layer symbol) (key string) (label (or string nil)))
  (returns bool)
  (effect local) (decide none) (answer sync) (wire request)
  (rust none "a native package names a prefix with its command's keys")
  (dispatch (core label-lisp-key "label_key_from_lisp"
                  "(&mut self, layer: &str, key: &str, label: Option<&str>) -> Result<(), WireError>"))
  (since 6))
