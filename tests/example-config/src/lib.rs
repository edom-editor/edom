//! The keys of an example init file, bound from Rust, for tests that drive edom through
//! them: a doom-like `SPC` leader map with which-key labels, Command and Option with
//! h/j/k/l, theme keys and consult's keys, as a user's `init.rkt` binds them
//! (`keymap-set`, `leader`, decision 0035). The core binds none of these itself.
//! `tests/integration/tests/owner_config.rs` loads a real init directory in the Lisp
//! runtime (when `EDOM_OWNER_CONFIG` names one) and checks it against this table, and
//! `core/tests/key_table.rs` checks this table against `docs/notes/owner-keys.md`.
//!
//! Every package of the build is enabled here, those off by default too (decision 0128),
//! as the example init file enables them: the core's own with [`editor`], a distribution's
//! with [`editor_with`] (decision 0182).

use edom_core::Editor;

/// `(layer, key, command)`: every key the example init binds that edom's core does not
/// bind the same way, but for those of the commands it defines in Lisp.
pub const KEYS: &[(&str, &str, &str)] = &[
    ("evil-leader", "SPC >", "find-file-other-window"),
    ("evil-leader", "SPC ?", "project-search"),
    ("evil-leader", "SPC S-SPC", "project-find-file-other-window"),
    ("evil-leader", "SPC TAB b", "switch-to-buffer"),
    ("evil-leader", "SPC TAB k", "workspace-close"),
    ("evil-leader", "SPC TAB m", "workspace-move-buffer"),
    ("evil-leader", "SPC TAB p", "project-workspace"),
    ("evil-leader", "SPC b B", "switch-to-buffer-any-workspace"),
    ("evil-leader", "SPC b C-k", "kill-other-buffers"),
    ("evil-leader", "SPC b K", "kill-other-buffers-in-workspace"),
    ("evil-leader", "SPC b L", "bookmark-bmenu-list"),
    ("evil-leader", "SPC b R", "rename-buffer"),
    ("evil-leader", "SPC ;", "eval-region"),
    ("evil-leader", "SPC b e", "eval-buffer"),
    ("evil-leader", "SPC b y", "copy-whole-buffer-to-clipboard"),
    ("evil-leader", "SPC e b", "eval-buffer"),
    ("evil-leader", "SPC e r", "eval-region"),
    ("evil-leader", "SPC c e p", "list-packages"),
    ("evil-leader", "SPC c t B", "blocker-toggle-site"),
    ("evil-leader", "SPC c t b", "blocker-mode"),
    ("evil-leader", "SPC c t f", "auto-fill-mode"),
    ("evil-leader", "SPC c t n", "theme-next"),
    ("evil-leader", "SPC c t p", "theme-previous"),
    ("evil-leader", "SPC c t s", "jinx-mode"),
    ("evil-leader", "SPC c t v", "visual-line-mode"),
    ("evil-leader", "SPC d", "dired-jump"),
    ("evil-leader", "SPC f C", "copy-this-file"),
    ("evil-leader", "SPC f D", "delete-this-file"),
    ("evil-leader", "SPC f R", "move-this-file"),
    ("evil-leader", "SPC g J", "majutsu-dispatch-global"),
    ("evil-leader", "SPC g b", "magit-blame-addition"),
    ("evil-leader", "SPC g j", "majutsu-log"),
    ("evil-leader", "SPC g l", "magit-log-buffer-file"),
    ("evil-leader", "SPC h b", "blocker-status"),
    ("evil-leader", "SPC h c", "describe-char"),
    ("evil-leader", "SPC h f", "describe-function"),
    ("evil-leader", "SPC h o", "describe-symbol"),
    ("evil-leader", "SPC o a", "share-airdrop"),
    ("evil-leader", "SPC o s", "share"),
    ("evil-leader", "SPC o u", "browse-url"),
    ("evil-leader", "SPC p e R", "envrc-reload-all"),
    ("evil-leader", "SPC p e a", "envrc-allow"),
    ("evil-leader", "SPC p e d", "envrc-deny"),
    ("evil-leader", "SPC p e l", "envrc-show-log"),
    ("evil-leader", "SPC p e r", "envrc-reload"),
    ("evil-leader", "SPC r =", "helia-format-buffer"),
    ("evil-leader", "SPC r B", "helia-notes-preview-browser"),
    ("evil-leader", "SPC r D", "helia-notes-set-due"),
    ("evil-leader", "SPC r P", "helia-open-pdf"),
    ("evil-leader", "SPC r S b", "helia-notes-build"),
    ("evil-leader", "SPC r S k", "helia-notes-serve-stop"),
    ("evil-leader", "SPC r S l", "helia-notes-serve-status"),
    ("evil-leader", "SPC r S r", "helia-notes-serve-restart"),
    ("evil-leader", "SPC r S s", "helia-notes-serve-start"),
    ("evil-leader", "SPC r T", "helia-notes-todo-here"),
    ("evil-leader", "SPC r a", "helia-notes-agenda"),
    ("evil-leader", "SPC r b", "helia-backlinks"),
    ("evil-leader", "SPC r c", "helia-notes-capture"),
    ("evil-leader", "SPC r d", "helia-goto-definition"),
    ("evil-leader", "SPC r f", "helia-notes-find"),
    ("evil-leader", "SPC r h", "helia-notes-add-tag"),
    ("evil-leader", "SPC r i", "helia-notes-insert"),
    ("evil-leader", "SPC r j", "helia-notes-daily"),
    ("evil-leader", "SPC r l", "helia-notes-append"),
    ("evil-leader", "SPC r p", "helia-preview"),
    ("evil-leader", "SPC r q a", "helia-notes-query-all-todos"),
    ("evil-leader", "SPC r q d", "helia-notes-query-definitions"),
    ("evil-leader", "SPC r q g", "helia-notes-query-by-tag"),
    ("evil-leader", "SPC r q i", "helia-notes-query-in-progress"),
    ("evil-leader", "SPC r q p", "helia-notes-query-pending"),
    ("evil-leader", "SPC r q q", "helia-query"),
    ("evil-leader", "SPC r q t", "helia-notes-query-todos"),
    ("evil-leader", "SPC r q x", "helia-notes-query-by-kind"),
    ("evil-leader", "SPC r r", "helia-notes-add-reference"),
    ("evil-leader", "SPC r s", "helia-notes-sync"),
    ("evil-leader", "SPC r t", "helia-notes-new"),
    ("evil-leader", "SPC r u", "helia-notes-toggle-unlisted"),
    ("evil-leader", "SPC r v P", "helia-notes-visibility-private"),
    ("evil-leader", "SPC r v a", "helia-notes-visibility-agent"),
    ("evil-leader", "SPC r v c", "helia-notes-visibility-collab"),
    ("evil-leader", "SPC r v p", "helia-notes-visibility-public"),
    ("evil-leader", "SPC r v s", "helia-notes-visibility-shared"),
    ("evil-leader", "SPC r v v", "helia-notes-set-visibility"),
    ("evil-leader", "SPC r x", "helia-notes-cycle-status"),
    ("evil-leader", "SPC s g", "project-search"),
    ("evil-leader", "SPC s l", "search-lines"),
    ("evil-leader", "SPC s o", "web-search"),
    ("evil-leader", "SPC t R", "terminal-rename"),
    ("evil-leader", "SPC t a", "terminal-sessions"),
    ("evil-leader", "SPC t b", "terminal-switch"),
    ("evil-leader", "SPC t d", "terminal-detach"),
    ("evil-leader", "SPC t k", "terminal-kill"),
    ("evil-leader", "SPC t n", "terminal-new"),
    ("evil-leader", "SPC t o", "terminal-other"),
    ("evil-leader", "SPC t p", "terminal-project"),
    ("evil-leader", "SPC t r", "terminal-remote"),
    ("evil-leader", "SPC t s", "terminal-split-below"),
    ("evil-leader", "SPC t t", "terminal"),
    ("evil-leader", "SPC t v", "terminal-split-right"),
    ("evil-motion", "C-n", "evil-next-line"),
    ("evil-motion", "C-p", "evil-previous-line"),
    ("evil-motion", "M-h", "evil-window-left"),
    ("evil-motion", "M-j", "evil-window-down"),
    ("evil-motion", "M-k", "evil-window-up"),
    ("evil-motion", "M-l", "evil-window-right"),
    ("global", "<f5>", "theme-next"),
    ("global", "C-<f5>", "load-theme"),
    ("global", "M-<f5>", "theme-random"),
    ("global", "M-g o", "imenu"),
    ("global", "M-s G", "project-search"),
    ("global", "M-s d", "project-find-file"),
    ("global", "M-s g", "project-search"),
    ("global", "S-<f5>", "theme-previous"),
    ("global", "s-H", "workspace-new-left"),
    ("global", "s-f", "fill-paragraph"),
    ("global", "s-L", "workspace-new"),
    ("global", "s-h", "workspace-left"),
    ("global", "s-j", "next-buffer"),
    ("global", "s-k", "previous-buffer"),
    ("global", "s-l", "workspace-right"),
    ("global", "s-q", "ignore"),
    ("global", "s-x", "cut-selection-or-execute-extended-command"),
    ("terminal/insert", "M-h", "windmove-left"),
    ("terminal/insert", "M-j", "windmove-down"),
    ("terminal/insert", "M-k", "windmove-up"),
    ("terminal/insert", "M-l", "windmove-right"),
    ("terminal/insert", "s-h", "workspace-left"),
    ("terminal/insert", "s-j", "next-buffer"),
    ("terminal/insert", "s-k", "previous-buffer"),
    ("terminal/insert", "s-l", "workspace-right"),
    ("terminal/insert", "s-x", "execute-extended-command"),
    ("web", "s-d", "bookmark-set"),
    ("web/insert", "M-h", "windmove-left"),
    ("web/insert", "M-j", "windmove-down"),
    ("web/insert", "M-k", "windmove-up"),
    ("web/insert", "M-l", "windmove-right"),
    ("web/insert", "s-d", "bookmark-set"),
    ("web/insert", "s-h", "workspace-left"),
    ("web/insert", "s-j", "next-buffer"),
    ("web/insert", "s-k", "previous-buffer"),
    ("web/insert", "s-l", "workspace-right"),
    ("evil-leader", "SPC q R", "restart-edom"),
    ("evil-leader", "SPC q f", "delete-frame"),
    ("evil-leader", "SPC q r", "reload-init"),
    ("global", "s-o", "browse-url"),
    ("global", "s-O", "browse-url-new-buffer"),
    ("web", "s-o", "browse-url"),
    ("web", "s-O", "browse-url-new-buffer"),
    ("web/insert", "s-o", "browse-url"),
    ("web/insert", "s-O", "browse-url-new-buffer"),
    ("terminal/insert", "s-o", "browse-url"),
    ("terminal/insert", "s-O", "browse-url-new-buffer"),
    // ghostel's keys from the owner's Emacs: `C-c` and a letter, which Emacs leaves to its
    // users (edom's own are `C-c C-t`, `C-c C-f`, ..., decision 0146).
    ("terminal", "C-c c", "terminal-new"),
    ("terminal", "C-c n", "terminal-new"),
    ("terminal", "C-c o", "terminal-other"),
    ("terminal", "C-c b", "terminal-switch"),
    ("terminal", "C-c s", "terminal-split-below"),
    ("terminal", "C-c v", "terminal-split-right"),
    ("terminal", "C-c k", "terminal-kill"),
    ("terminal/insert", "C-c c", "terminal-new"),
    ("terminal/insert", "C-c n", "terminal-new"),
    ("terminal/insert", "C-c o", "terminal-other"),
    ("terminal/insert", "C-c b", "terminal-switch"),
    ("terminal/insert", "C-c s", "terminal-split-below"),
    ("terminal/insert", "C-c v", "terminal-split-right"),
    ("terminal/insert", "C-c k", "terminal-kill"),
    ("terminal/insert", "C-c e", "terminal-send-escape"),
    // evil's window map under `C-c w`, as from the leader's `SPC w` (a keymap, decision 0145).
    ("terminal/insert", "C-c w", "evil-window-map"),
];

/// The names the example init gives the leader map's groups (`leader-group`).
pub const LABELS: &[(&str, &str)] = &[
    ("SPC e", "Eval"),
    ("SPC c", "Configuration"),
    ("SPC c n", "Configure Nix"),
    ("SPC c e", "Configure edom"),
    ("SPC c t", "Toggles"),
    ("SPC s", "search"),
    ("SPC p", "Project"),
    ("SPC p e", "envrc"),
    ("SPC w", "Evil window"),
    ("SPC f", "File Management"),
    ("SPC b", "Buffer"),
    ("SPC h", "Help"),
    ("SPC t", "Terminal"),
    ("SPC g", "VCS"),
    ("SPC m", "Music"),
    ("SPC TAB", "Tabs"),
    ("SPC n", "Org"),
    ("SPC r", "Notes"),
    ("SPC r q", "Query"),
    ("SPC r S", "Server"),
    ("SPC r v", "visibility"),
];

/// Bind the example keys and name the groups in `ed`, as the example init file does.
pub fn bind(ed: &mut Editor) {
    for (layer, key, command) in KEYS {
        ed.bind_key_from_lisp(layer, key, command, None)
            .unwrap_or_else(|e| panic!("{layer} {key}: {e}"));
    }
    for (key, label) in LABELS {
        ed.label_key_from_lisp("evil-leader", key, Some(label))
            .unwrap_or_else(|e| panic!("{key}: {e}"));
    }
}

/// Enable every package registered with `ed`, those off by default too (decision 0128),
/// each after those it needs.
pub fn enable_all_packages(ed: &mut Editor) {
    let names: Vec<String> = ed.packages().into_iter().map(|p| p.name).collect();
    for name in names {
        ed.package_enable(&name)
            .unwrap_or_else(|e| panic!("package {name}: {}", e.message));
    }
}

/// A new editor with the core's packages and `packages` (a distribution's list,
/// decision 0182), every one enabled, and the example keys. Evil is left off, as
/// `Editor::new` leaves it; binding in its layers defines them, as an init file's bindings
/// do.
pub fn editor_with(packages: Vec<edom_dist::edom_api::package::NativePackage>) -> Editor {
    let mut ed = edom_dist::editor_with(packages);
    enable_all_packages(&mut ed);
    bind(&mut ed);
    ed
}

/// [`editor_with`] the core's packages alone: edom as its own binary has it.
pub fn editor() -> Editor {
    editor_with(Vec::new())
}
