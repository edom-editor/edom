# The owner's keys in edom

Every key binding the owner's Emacs configuration defines (`~/.emacs.d/`,
read 2026-11-16), and what edom does with it. The configuration's own bindings come first,
in the order of its files; then the package keymaps it relies on (evil-collection's magit and
dired, majutsu-evil, evil-ghostel, agda2-mode, helia-mode); then evil defaults that edom
lacks. Decision 0027.

**Bound in** says where edom binds the key (decision 0035): `core` is edom's own
default, in Rust, there for everyone; `~/.edom` is the owner's init file
(`~/dotfiles/edom/keys.rkt`, loaded from `~/.edom`), so a fresh edom does not have it;
`core, ~/.edom` is a default the owner's file binds again, to keep his whole leader map in
one place.

`core/tests/owner_keys.rs` reads the tables below. For every row whose status is `have`,
`ported`, `different` or `conflict` and whose edom cell is a single command, it sets up the
context and asks `describe-key` what the key runs there; a row that stops matching fails the
test. So the tables are the list of what is checked: change a binding and change its row.

**Where** says the context the key is looked up in:

| Where | Meaning |
|---|---|
| `leader` | Evil normal state in a text buffer (the `SPC` leader). |
| `normal`, `visual`, `insert` | That evil state in a text buffer. |
| `global` | Evil off (`--emacs`), a text buffer. Keys in the `global` layer apply in every state that does not bind them. |
| `minibuffer`, `minibuffer-normal` | `M-x` open, in insert or normal state. |
| `file-prompt` | `find-file` open, insert state. |
| `jj`, `magit`, `dired`, `agda`, `helia`, `terminal` | A buffer of that kind (its keymap layers), normal state. |
| `terminal-insert` | A terminal in insert state, where keys go to the program unless bound. |

**Status:** `have`: edom already had it. `ported`: bound (and, where the cell says so, the
command written) for this comparison. `different`: bound to the nearest edom command, which
behaves differently in the way the note says. `conflict`: edom binds the key to something
else; the note says why it was left. `in progress`: another piece of work is doing it.
`needs a feature`: the command needs something edom does not have; listed with an estimate
at the end. `n/a`: not applicable, for the reason given. `default`: one of edom's own
defaults for everyone (the macOS Command keys), not the owner's configuration; kept in
Rust when the owner's keys move to a Lisp configuration.

## Leader keys (`keybinds.el`)

| Key | Where | Owner's command | edom | Bound in | Status | Note |
|---|---|---|---|---|---|---|
| `SPC u` | `leader` | my-universal-argument-with-leader | `universal-argument` | core, ~/.edom | have | `SPC u u` is 16. |
| `SPC ;` | `leader` | eval-region | `eval-region` | ~/.edom | ported | New (decision 0040): the selection, evaluated in the control Lisp. |
| `SPC e r` | `leader` | eval-region | `eval-region` | ~/.edom | ported | As `SPC ;`. |
| `SPC e b` | `leader` | eval-buffer | `eval-buffer` | ~/.edom | ported | New (decision 0040): the whole buffer. |
| `SPC SPC` | `leader` | project-find-file | `project-find-file` | core, ~/.edom | have |  |
| `SPC S-SPC` | `leader` | my/project-find-file-other-window | `project-find-file-other-window` | ~/.edom | have |  |
| `SPC C-SPC` | `leader` | my/project-find-file-other-frame | — | — | n/a | edom has one window per app; no frames. |
| `SPC .` | `leader` | find-file | `find-file` | core, ~/.edom | have |  |
| `SPC >` | `leader` | find-file-other-window | `find-file-other-window` | ~/.edom | have |  |
| `SPC C-.` | `leader` | find-file-other-frame | — | — | n/a | No frames. |
| `SPC ,` | `leader` | consult-buffer | `switch-to-buffer` | core, ~/.edom | have | The workspace's buffers, as with tabspaces. |
| `SPC :` | `leader` | execute-extended-command | `execute-extended-command` | core, ~/.edom | have |  |
| `SPC x` | `leader` | scratch-buffer | `scratch-buffer` | core, ~/.edom | have |  |
| `SPC d` | `leader` | dired-jump | `dired-jump` | ~/.edom | have |  |
| `SPC ?` | `leader` | consult-ripgrep | `project-search` | ~/.edom | have |  |
| `SPC c e i` | `leader` | find-file init.el | `edit-edom-init` | ~/.edom | ported | Visits `~/.edom/init.rkt` (was Emacs's `init.el`). |
| `SPC c e k` | `leader` | find-file keybinds.el | `edit-edom-keys` | ~/.edom | ported | Visits `~/.edom/keys.rkt`. |
| `SPC c e c` | — | — | `edit-edom-commands` | ~/.edom | ported | Visits `~/.edom/commands.rkt`. |
| `SPC c e p` | `leader` | find-file packages.el | `list-packages` | ~/.edom | ported | Opens the package list (decision 0039). |
| `SPC c n f` | `leader` | find-file flake.nix | `edit-nix-flake` | ~/.edom | ported | New command: `~/dotfiles/flake.nix`. |
| `SPC c n p` | `leader` | find-file packages.nix | `edit-nix-packages` | ~/.edom | ported | New command: `~/dotfiles/packages.nix`. |
| `SPC c n r` | `leader` | nix-rebuild | `nix-rebuild` | ~/.edom | ported | New command: `sudo darwin-rebuild switch` with the shell on a terminal in `~/dotfiles` (`*nix-rebuild*`, kept when it exits), which must be trusted. The owner's runs in the current directory. |
| `SPC c t s` | `leader` | jinx-mode | `jinx-mode` | ~/.edom | ported | New: spell checking with NSSpellChecker, visible text only, comments and strings in code (decision 0030). |
| `SPC c t v` | `leader` | visual-line-mode | `visual-line-mode` | ~/.edom | have | EN-0007. Prose files also get visual-fill-column-mode (EN-0008), which the configuration has no key for; none added. |
| `SPC c t f` | `leader` | auto-fill-mode | `auto-fill-mode` | ~/.edom | have | EV-0022. |
| `SPC s p` | `leader` | consult-ripgrep | `project-search` | core, ~/.edom | have |  |
| `SPC s d` | `leader` | my/consult-ripgrep-current-dir | `search-directory` | core, ~/.edom | have |  |
| `SPC s s` | `leader` | consult-line | `search-lines` | core, ~/.edom | have |  |
| `SPC s l` | `leader` | consult-line | `search-lines` | ~/.edom | have |  |
| `SPC s g` | `leader` | consult-grep | `project-search` | ~/.edom | ported | ripgrep does the search grep did. |
| `SPC s i` | `leader` | consult-imenu | `imenu` | core, ~/.edom | have |  |
| `SPC s o` | `leader` | my/web-search | `web-search` | ~/.edom | have |  |
| `SPC p f` | `leader` | project-find-file | `project-find-file` | core, ~/.edom | have |  |
| `SPC p p` | `leader` | project-switch-project | `project-switch` | core, ~/.edom | have |  |
| `SPC w v` | `leader` | evil-window-map | `evil-window-vsplit` | core, ~/.edom | have | The whole `C-w` map is under `SPC w`; `core/tests/windows.rs` checks it. |
| `SPC w u` | `leader` | winner-undo (`evil.el`) | `winner-undo` | core, ~/.edom | have |  |
| `SPC w U` | `leader` | winner-redo (`evil.el`) | `winner-redo` | core, ~/.edom | have |  |
| `SPC f r` | `leader` | consult-recent-file | `recent-files` | core, ~/.edom | have |  |
| `SPC f R` | `leader` | move-this-file | `move-this-file` | ~/.edom | have |  |
| `SPC f D` | `leader` | delete-this-file | `delete-this-file` | ~/.edom | have |  |
| `SPC f C` | `leader` | copy-this-file | `copy-this-file` | ~/.edom | have |  |
| `SPC f y` | `leader` | copy-buffer-file-path | `copy-buffer-file-path` | core, ~/.edom | have |  |
| `SPC f s` | `leader` | save-buffer | `save-buffer` | core, ~/.edom | have |  |
| `SPC f S` | `leader` | write-file | `write-file` | core, ~/.edom | have |  |
| `SPC b e` | `leader` | eval-buffer | `eval-buffer` | ~/.edom | ported | As `SPC e b`. |
| `SPC b b` | `leader` | consult-buffer | `switch-to-buffer` | core, ~/.edom | have |  |
| `SPC b [` | `leader` | previous-buffer | `previous-buffer` | core, ~/.edom | have |  |
| `SPC b ]` | `leader` | next-buffer | `next-buffer` | core, ~/.edom | have |  |
| `SPC b d` | `leader` | kill-current-buffer | `kill-current-buffer` | core, ~/.edom | have |  |
| `SPC b k` | `leader` | kill-current-buffer | `kill-current-buffer` | core, ~/.edom | have |  |
| `SPC b l` | `leader` | evil-switch-to-windows-last-buffer | `evil-switch-to-windows-last-buffer` | core, ~/.edom | have |  |
| `SPC b r` | `leader` | revert-buffer-no-confirm | `revert-buffer` | core, ~/.edom | have | edom's never asks: it is one undo step. |
| `SPC b R` | `leader` | rename-buffer | `rename-buffer` | ~/.edom | ported | New command. |
| `SPC b K` | `leader` | my/kill-other-buffers-in-workspace | `kill-other-buffers-in-workspace` | ~/.edom | ported | New command. Buffers of no workspace stay, as `tabspaces-include-buffers` do. |
| `SPC b C-k` | `leader` | kill-other-buffers | `kill-other-buffers` | ~/.edom | ported | New command. Both ask once if files have unsaved changes. |
| `SPC b y` | `leader` | copy-whole-buffer-to-clipboard | `copy-whole-buffer-to-clipboard` | ~/.edom | have |  |
| `SPC b B` | `leader` | my/switch-buffer-any-workspace | `switch-to-buffer-any-workspace` | ~/.edom | have | `SPC u SPC b B` brings it here. |
| `SPC b m` | `leader` | bookmark-set | `bookmark-set` | core, ~/.edom | have |  |
| `SPC b M` | `leader` | bookmark-delete | `bookmark-delete` | core, ~/.edom | have |  |
| `SPC b L` | `leader` | bookmark-bmenu-list | `bookmark-bmenu-list` | ~/.edom | have |  |
| `SPC RET` | `leader` | bookmark-jump | `bookmark-jump` | core, ~/.edom | have |  |
| `SPC h f` | `leader` | describe-function | `describe-function` | ~/.edom | have | Commands and the control Lisp's functions (decision 0079). In `*Help*`, in another window: `RET` on the source opens it, `q` quits (decision 0055). |
| `SPC h k` | `leader` | describe-key | `describe-key` | core, ~/.edom | have | In `*Help*` (decision 0055); `C-h c` (`describe-key-briefly`) answers in the echo area. |
| `SPC h c` | `leader` | describe-char | `describe-char` | ~/.edom | ported | New command: what-cursor-position's line in the echo area, no help buffer. |
| `SPC h v` | `leader` | describe-variable | `describe-variable` | core | ported | The control Lisp's variables (top-level `define`s, with a docstring when given) and every setting: the core's, the packages', those Lisp defines (`define-setting`) and Elisp options. In `*Help*`: kind, package, type, value, default, the buffer's own value, where set and defined, the docstring (decisions 0040, 0055). |
| `SPC h o` | `leader` | describe-symbol | `describe-symbol` | ~/.edom | ported | Functions, commands and variables (decision 0079). |
| `SPC h m` | `leader` | describe-mode | `describe-mode` | core, ~/.edom | ported | Was on `C-h m` only. In `*Help*`: the layers and their keys (decision 0055). |
| `SPC h F` | `leader` | describe-face | — | — | needs a feature | The theme's faces by name. |
| `SPC h w` | `leader` | where-is | `where-is` | core, ~/.edom | have |  |
| `SPC h .` | `leader` | display-local-help | — | — | n/a | The echo area shows the diagnostic at point by itself. |
| `SPC t t` | `leader` | ghostel | `terminal` | ~/.edom | have |  |
| `SPC t n` | `leader` | my/ghostel-new | `terminal-new` | ~/.edom | have |  |
| `SPC t o` | `leader` | ghostel-other | `terminal-other` | ~/.edom | have |  |
| `SPC t p` | `leader` | ghostel-project | `terminal-project` | ~/.edom | have |  |
| `SPC t s` | `leader` | my/ghostel-split-below | `terminal-split-below` | ~/.edom | have |  |
| `SPC t v` | `leader` | my/ghostel-split-right | `terminal-split-right` | ~/.edom | have |  |
| `SPC t b` | `leader` | consult-ghostel | `terminal-switch` | ~/.edom | have |  |
| `SPC t k` | `leader` | my/ghostel-kill | `terminal-kill` | ~/.edom | have |  |
| `SPC g g` | `leader` | magit-status | `magit-status` | core, ~/.edom | have |  |
| `SPC g j` | `leader` | majutsu | `majutsu-log` | ~/.edom | have |  |
| `SPC g J` | `leader` | majutsu-dispatch | `majutsu-dispatch-global` | ~/.edom | ported | The jj menu (VC-0007) over the log of the repository the buffer is in, which it opens first. |
| `SPC g r` | `leader` | agent-review | — | — | needs a feature | agent-review. |
| `SPC g R` | `leader` | agent-review-start | — | — | needs a feature | agent-review. |
| `SPC m s` | `leader` | superdirt-start | — | — | needs a feature | SuperDirt. |
| `SPC m k` | `leader` | superdirt-stop | — | — | needs a feature | SuperDirt. |
| `SPC m r` | `leader` | superdirt-restart | — | — | needs a feature | SuperDirt. |
| `SPC m t` | `leader` | tidal-start-haskell | — | — | needs a feature | Tidal. |
| `SPC m R` | `leader` | tidal-restart-all | — | — | needs a feature | Tidal and SuperDirt. |
| `SPC TAB TAB` | `leader` | tab-switch | `workspace-switch` | core, ~/.edom | have |  |
| `SPC TAB n` | `leader` | tab-bar-new-tab | `workspace-new` | core, ~/.edom | have |  |
| `SPC TAB d` | `leader` | tab-bar-close-tab | `workspace-close` | core, ~/.edom | different | Removes the workspace's buffers too, as `SPC TAB k`. |
| `SPC TAB r` | `leader` | tab-bar-rename-tab | `workspace-rename` | core, ~/.edom | have |  |
| `SPC TAB ]` | `leader` | tab-next | `workspace-next` | core, ~/.edom | have |  |
| `SPC TAB [` | `leader` | tab-previous | `workspace-previous` | core, ~/.edom | have |  |
| `SPC TAB 1` | `leader` | tab-bar-select-tab 1 | `workspace-select` | core, ~/.edom | have | And `2` to `9`. |
| `SPC TAB 9` | `leader` | tab-bar-select-tab 9 | `workspace-select` | core, ~/.edom | have |  |
| `SPC TAB p` | `leader` | tabspaces-open-or-create-project-and-workspace | `project-workspace` | ~/.edom | have |  |
| `SPC TAB k` | `leader` | tabspaces-kill-buffers-close-workspace | `workspace-close` | ~/.edom | have |  |
| `SPC TAB b` | `leader` | tabspaces-switch-to-buffer | `switch-to-buffer` | ~/.edom | have |  |
| `SPC TAB m` | `leader` | my/workspace-move-buffer | `workspace-move-buffer` | ~/.edom | have |  |
| `SPC TAB s` | `leader` | tabspaces-save-session | — | — | needs a feature | Saving the session now (it is saved on quit). |
| `SPC TAB l` | `leader` | tabspaces-restore-session | — | — | needs a feature | Restoring it now (it is restored at start). |
| `SPC TAB S` | `leader` | project-remember-projects-under | — | — | needs a feature | Finding projects under a directory. |
| `SPC n a` | `leader` | org-agenda | — | — | n/a | Org is not planned (`porting.md`). |
| `SPC n t` | `leader` | org-todo-list | — | — | n/a | Org. |
| `SPC n c` | `leader` | org-capture | — | — | n/a | Org. |
| `SPC n o` | `leader` | org-agenda-open-link | — | — | n/a | Org. |
| `SPC q q` | `leader` | save-buffers-kill-terminal | `save-buffers-kill-terminal` | core, ~/.edom | have |  |
| `SPC q r` | `leader` | my/reload-config | `reload-init` | ~/.edom | ported | New command (decision 0035): checks the init files again, starts the Lisp runtime afresh and loads them; the keys they bound before are put back as edom has them first. |
| `SPC q R` | `leader` | my/restart-emacs-daemon | `restart-edom` | ~/.edom | ported | New command: quits as `SPC q q` does (asking about unsaved files) and starts edom again; the session comes back as after any quit. |
| `SPC q f` | `leader` | — | `delete-frame` | ~/.edom | ported | New key (doom's, WIN-0018): closes this frame (OS window); its workspace stays in the list. The last frame quits as `SPC q q` does. |
| `SPC r f` | `leader` | helia-notes-find | `helia-notes-find` | ~/.edom | have |  |
| `SPC r d` | `leader` | helia-goto-definition | `helia-goto-definition` | ~/.edom | have |  |
| `SPC r b` | `leader` | helia-backlinks | `helia-backlinks` | ~/.edom | have |  |
| `SPC r t` | `leader` | helia-notes-new | `helia-notes-new` | ~/.edom | have |  |
| `SPC r c` | `leader` | helia-notes-capture | `helia-notes-capture` | ~/.edom | have |  |
| `SPC r i` | `leader` | helia-notes-insert | `helia-notes-insert` | ~/.edom | have |  |
| `SPC r l` | `leader` | helia-notes-append | `helia-notes-append` | ~/.edom | have |  |
| `SPC r j` | `leader` | helia-notes-daily | `helia-notes-daily` | ~/.edom | have |  |
| `SPC r T` | `leader` | helia-notes-todo-here | `helia-notes-todo-here` | ~/.edom | have |  |
| `SPC r a` | `leader` | helia-notes-agenda | `helia-notes-agenda` | ~/.edom | have |  |
| `SPC r q t` | `leader` | helia-notes-query-todos | `helia-notes-query-todos` | ~/.edom | have |  |
| `SPC r q p` | `leader` | helia-notes-query-pending | `helia-notes-query-pending` | ~/.edom | have |  |
| `SPC r q i` | `leader` | helia-notes-query-in-progress | `helia-notes-query-in-progress` | ~/.edom | have |  |
| `SPC r q d` | `leader` | helia-notes-query-definitions | `helia-notes-query-definitions` | ~/.edom | have |  |
| `SPC r q a` | `leader` | helia-notes-query-all-todos | `helia-notes-query-all-todos` | ~/.edom | have |  |
| `SPC r q g` | `leader` | helia-notes-query-by-tag | `helia-notes-query-by-tag` | ~/.edom | have |  |
| `SPC r q x` | `leader` | helia-notes-query-by-kind | `helia-notes-query-by-kind` | ~/.edom | have |  |
| `SPC r q q` | `leader` | helia-query | `helia-query` | ~/.edom | have |  |
| `SPC r s` | `leader` | helia-notes-sync | `helia-notes-sync` | ~/.edom | have |  |
| `SPC r p` | `leader` | helia-preview | `helia-preview` | ~/.edom | have |  |
| `SPC r B` | `leader` | helia-notes-preview-browser | `helia-notes-preview-browser` | ~/.edom | have |  |
| `SPC r h` | `leader` | helia-notes-add-tag | `helia-notes-add-tag` | ~/.edom | have | Edits the header in the buffer, keeping the other tags (HEL-0016). |
| `SPC r v v` | `leader` | — | `helia-notes-set-visibility` | ~/.edom | ported | New (HEL-0016): pick the entry's visibility, the current level first. |
| `SPC r v p` | `leader` | — | `helia-notes-visibility-public` | ~/.edom | ported | New (HEL-0016). |
| `SPC r v s` | `leader` | — | `helia-notes-visibility-shared` | ~/.edom | ported | New (HEL-0016). |
| `SPC r v c` | `leader` | — | `helia-notes-visibility-collab` | ~/.edom | ported | New (HEL-0016). |
| `SPC r v P` | `leader` | — | `helia-notes-visibility-private` | ~/.edom | ported | New (HEL-0016). |
| `SPC r v a` | `leader` | — | `helia-notes-visibility-agent` | ~/.edom | ported | New (HEL-0016). |
| `SPC r =` | `leader` | — | `helia-format-buffer` | ~/.edom | ported | New (HEL-0017): format the entry (header, indentation, blank lines). |
| `SPC r u` | `leader` | helia-notes-toggle-unlisted | `helia-notes-toggle-unlisted` | ~/.edom | have |  |
| `SPC r D` | `leader` | helia-notes-set-due | `helia-notes-set-due` | ~/.edom | have |  |
| `SPC r P` | `leader` | helia-notes-set-priority | `helia-open-pdf` | ~/.edom | different | The owner's choice (HEL-0015): the entry's PDF, in a PDF buffer. `helia-notes-set-priority` has no key in edom (`M-x`). Emacs has no command to open an entry's PDF, so its `SPC r P` stays. |
| `SPC r x` | `leader` | helia-notes-cycle-status | `helia-notes-cycle-status` | ~/.edom | have |  |
| `SPC r r` | `leader` | helia-notes-add-reference | `helia-notes-add-reference` | ~/.edom | have |  |
| `SPC r S s` | `leader` | helia-notes-serve-start | `helia-notes-serve-start` | ~/.edom | have |  |
| `SPC r S k` | `leader` | helia-notes-serve-stop | `helia-notes-serve-stop` | ~/.edom | have |  |
| `SPC r S r` | `leader` | helia-notes-serve-restart | `helia-notes-serve-restart` | ~/.edom | have |  |
| `SPC r S l` | `leader` | helia-notes-serve-status | `helia-notes-serve-status` | ~/.edom | have |  |
| `SPC r S b` | `leader` | helia-notes-build | `helia-notes-build` | ~/.edom | have |  |
| `SPC o s` | `leader` | — | `share` | ~/.edom | ported | New command (WV-0056): the system's share picker (AirDrop, Messages, Mail, ...) for a page's URL, a PDF's file or the visited file. Also on pages and in PDFs (the leader is above their layers). |
| `SPC o a` | `leader` | — | `share-airdrop` | ~/.edom | ported | New command (WV-0056): as `SPC o s`, straight to AirDrop. |

The which-key group names are the owner's `:which-key` strings: `SPC e` Eval, `SPC c`
Configuration, `SPC c n` Configure Nix, `SPC c e` Configure edom, `SPC c t` Toggles,
`SPC s` search, `SPC p` Project, `SPC w` Evil window, `SPC f` File Management, `SPC b`
Buffer, `SPC h` Help, `SPC t` Terminal, `SPC g` VCS, `SPC m` Music, `SPC TAB` Tabs, `SPC n`
Org, `SPC r` Notes, `SPC r q` Query, `SPC r S` Server, `SPC r v` visibility (`core/src/which_key.rs`;
`core/tests/owner_keys.rs` checks them). `SPC q` has none in the configuration and none here.

## Other keys of `keybinds.el` and `ui.el`

| Key | Where | Owner's command | edom | Bound in | Status | Note |
|---|---|---|---|---|---|---|
| `s-h` | `normal` | tab-previous | `workspace-left` | ~/.edom | have | All states, and with evil off. |
| `s-l` | `normal` | tab-next | `workspace-right` | ~/.edom | have |  |
| `s-j` | `normal` | next-buffer | `next-buffer` | ~/.edom | have | In this workspace. |
| `s-k` | `normal` | previous-buffer | `previous-buffer` | ~/.edom | have |  |
| `s-h` | `global` | tab-previous | `workspace-left` | ~/.edom | have |  |
| `M-h` | `normal` | my/window-left | `evil-window-left` | ~/.edom | have | Also visual state; nothing at the edge. |
| `M-j` | `normal` | my/window-down | `evil-window-down` | ~/.edom | have |  |
| `M-k` | `normal` | my/window-up | `evil-window-up` | ~/.edom | have |  |
| `M-l` | `normal` | my/window-right | `evil-window-right` | ~/.edom | have |  |
| `M-h` | `visual` | my/window-left | `evil-window-left` | ~/.edom | have |  |
| `C-n` | `normal` | my/next-thing | `evil-next-line` | ~/.edom | ported | Was Emacs's `next-line`. A mode's own `C-n` (sections, prompts) comes first, as the rows for `jj`, `magit` and `terminal` show. |
| `C-p` | `normal` | my/previous-thing | `evil-previous-line` | ~/.edom | ported |  |
| `C-n` | `visual` | my/next-thing | `evil-next-line` | ~/.edom | ported |  |
| `<next>` | `normal` | my-scroll-down-continuous | `evil-scroll-line-down` | core | different | A line per press, keeping point on screen; held down, key repeat scrolls on. The owner's goes on for 0.1 s after the last press. |
| `<prior>` | `normal` | my-scroll-up-continuous | `evil-scroll-line-up` | core | different |  |
| `ESC` | `normal` | transient-quit-one (transient-base-map) | — | — | n/a | No transients; edom's two-key prefixes (`f f`, `P p`) stand in for them. |
| `s-f` | `global` | — | `fill-paragraph` | ~/.edom | ported | New (decision 0048): `M-q` for a Mac, since aerospace takes `alt-q`. With a visual selection it fills every paragraph the selection touches (`fill-region`) and leaves visual state. |
| `s-q` | `global` | ignore | `ignore` | ~/.edom | ported | **Changed**: was `save-buffers-kill-terminal` (WS-0009). Quit with `SPC q q` or `C-x C-c`. |
| `s-o` | `global` | — | `browse-url` | ~/.edom | ported | New key (2026-11-17), as in Zen: open a URL or search. Also on pages, in a page's fields and in terminals' insert state. |
| `s-O` | `global` | — | `browse-url-new-buffer` | ~/.edom | ported | New key: the same in a new page buffer. |
| `<f5>` | `global` | modus-themes-rotate | `theme-next` | ~/.edom | different | edom's own cycle of ten themes (decision 0033), settable with `(setopt theme-cycle '(...))`. Pages keep `<f5>` as reload. |
| `S-<f5>` | `global` | — | `theme-previous` | ~/.edom | ported | New key: back along the cycle. |
| `C-<f5>` | `global` | modus-themes-select | `load-theme` | ~/.edom | ported | Reads a theme with live preview: moving shows each, `RET` keeps it, `C-g` puts the old one back. |
| `M-<f5>` | `global` | modus-themes-load-random | `theme-random` | ~/.edom | ported | A theme of the cycle other than the one shown. |
| `SPC h t` | `leader` | — | `load-theme` | core, ~/.edom | ported | New key (doom's load-theme): the picker, also on pages, where `<f5>` reloads. |
| `SPC c t n` | `leader` | — | `theme-next` | ~/.edom | ported | New key, beside the other toggles. |
| `SPC c t p` | `leader` | — | `theme-previous` | ~/.edom | ported | New key. |
| `C-x C-=` | `global` | text-scale-adjust | `text-scale-increase` | core | ported | This buffer's text a step (1.2 times) larger, in every window showing it (decision 0032). `C-x C-+` too. Repeating with `=` alone, as Emacs's repeat map does, is not done. |
| `C-x C--` | `global` | text-scale-adjust | `text-scale-decrease` | core | ported |  |
| `C-x C-0` | `global` | text-scale-adjust | `text-scale-reset` | core | ported |  |
| `s-=` | `global` | — | `global-text-scale-increase` | core | ported | New key: the whole frame's text, terminals, mode lines and popups included. On a page `s-=` zooms the page (`web-zoom-in`), as before. `s-+` too. |
| `s--` | `global` | — | `global-text-scale-decrease` | core | ported | On a page, `web-zoom-out`. |
| `s-0` | `global` | — | `global-text-scale-reset` | core | ported | On a page, `web-zoom-reset`. |
| — | — | global-display-line-numbers-mode (`ui.el`) | `global-display-line-numbers-mode` | core | ported | No key, as in the owner's Emacs and in Emacs (EN-0018). Off by default in edom as in Emacs; the owner's init turns it on with `(run-command "global-display-line-numbers-mode" 1)`. Terminals, pages and the minibuffer are left out, as ghostel's hook does. `display-line-numbers-mode` toggles a buffer, `set-display-line-numbers-type` takes `t`, `relative` or `visual`. A key on `SPC c t l` beside the other toggles would fit; none is bound. |

## `evil.el`

| Key | Where | Owner's command | edom | Bound in | Status | Note |
|---|---|---|---|---|---|---|
| `C-u` | `normal` | evil-scroll-up (`evil-want-C-u-scroll`) | `evil-scroll-up` | core | have |  |
| `C-w u` | `normal` | winner-undo | `winner-undo` | core | have |  |
| `C-w U` | `normal` | winner-redo | `winner-redo` | core | have |  |
| `S` | `visual` | evil-surround-region | `evil-surround-region` | core | have | `ys`, `cs`, `ds` too (`core/tests/evil_addons.rs`). |
| `g S` | `visual` | evil-Surround-region | `evil-Surround-region` | core | have |  |
| `i i` | `visual` | evil-indent-plus-i-indent | `evil-indent-plus-i-indent` | core | have | And `a i`, `i I`, `a I`, `i J`, `a J`. |
| `a J` | `visual` | evil-indent-plus-a-indent-up-down | `evil-indent-plus-a-indent-up-down` | core | have |  |
| `g l` | `normal` | evil-lion-left | `evil-lion-left` | core | have |  |
| `g L` | `normal` | evil-lion-right | `evil-lion-right` | core | have |  |
| `g c` | `normal` | evil-commentary | `evil-commentary` | core | have |  |
| `g y` | `normal` | evil-commentary-yank | `evil-commentary-yank` | core | have |  |
| `s-/` | `normal` | evil-commentary-line | `evil-commentary-line` | core | have |  |
| `z f` | `normal` | vimish-fold | — | — | needs a feature | Folds in text buffers (and evil-vimish-fold's other `z` keys). |
| `u` | `normal` | evil-undo (undo-tree) | `evil-undo` | core | have |  |
| `C-r` | `normal` | evil-redo (undo-tree) | `evil-redo` | core | have |  |
| `C-x u` | `global` | undo-tree-visualize | `undo-tree-visualize` | core | have |  |
| `ESC` | `minibuffer` | evil-normal-state (`evil-want-minibuffer`) | `evil-normal-state` | core | have |  |
| `ESC` | `minibuffer-normal` | abort-recursive-edit | `minibuffer-keyboard-quit` | core | have |  |

evil-visual-mark-mode shows marks and binds no key; evil-org is for Org (not planned);
evil-collection's ediff keys are for ediff, which edom does not have.

## `packages.el`: magit, majutsu, ghostel, jinx

| Key | Where | Owner's command | edom | Bound in | Status | Note |
|---|---|---|---|---|---|---|
| `ESC` | `magit` | magit-mode-bury-buffer | `edom-vc-quit` | core | have |  |
| `TAB` | `jj` | magit-section-toggle | `section-toggle` | core | have |  |
| `S-TAB` | `jj` | magit-section-cycle-global (`<backtab>`) | `section-cycle-global` | core | ported | New command: everything shown, or everything below the top level folded. |
| `z o` | `jj` | magit-section-show | `section-show` | core | have |  |
| `z c` | `jj` | magit-section-hide | `section-hide` | core | have |  |
| `z a` | `jj` | magit-section-toggle | `section-toggle` | core | have |  |
| `z R` | `jj` | magit-section-show-children | `section-show-children` | core | have |  |
| `z M` | `jj` | magit-section-hide-children | `section-hide-children` | core | have |  |
| `f` | `jj` | majutsu-git-fetch-transient | `majutsu-git-fetch-transient` | core | ported | A menu (VC-0007): `-t`, `-A`, `=r` remote, `-b` branch; `f` fetches. |
| `F` | `jj` | majutsu-git-fetch-transient | `majutsu-git-fetch-transient` | core | ported |  |
| `P` | `jj` | majutsu-git-push-transient | `majutsu-git-push-transient` | core | ported | `-a`, `-t`, `-D`, `-E`, `-P`, `-y`, `=r` remote, `-b` bookmark, `-c` change; `p` pushes. |
| `i` | `jj` | my/majutsu-gitignore | `majutsu-ignore` | core | have |  |
| `A` | `jj` | agent-review-majutsu | `majutsu-new-with-after` | core | conflict | edom has no agent-review; `A` is majutsu's new-after until it has. |
| `C-j` | `jj` | magit-section-forward (majutsu-evil) | `section-forward` | core | ported |  |
| `C-k` | `jj` | magit-section-backward (majutsu-evil) | `section-backward` | core | ported |  |
| `C-n` | `jj` | my/next-thing | `section-forward` | core | have |  |
| `C-p` | `jj` | my/previous-thing | `section-backward` | core | have |  |
| `]` | `jj` | magit-section-forward-sibling | `section-forward-sibling` | core | have |  |
| `[` | `jj` | magit-section-backward-sibling | `section-backward-sibling` | core | have |  |
| `C-z` | `terminal-insert` | evil-emacs-state | — | — | n/a | Insert state already passes keys to the program as ghostel's Emacs state does; `C-z` reaches it (suspend). |
| `S-RET` | `terminal-insert` | ghostel-send-key j ctrl | `terminal-send-newline` | core | have |  |
| `M-RET` | `terminal-insert` | ghostel-send-key j ctrl | `terminal-send-newline` | core | have |  |
| `C-c c` | `terminal-insert` | my/ghostel-new | `terminal-new` | ~/.edom | have | Emacs leaves `C-c` and a letter to its users; edom's own key is `C-c C-` and a letter (decision 0146). |
| `C-c n` | `terminal-insert` | my/ghostel-new | `terminal-new` | ~/.edom | have |  |
| `C-c o` | `terminal-insert` | ghostel-other | `terminal-other` | ~/.edom | have |  |
| `C-c b` | `terminal-insert` | consult-ghostel | `terminal-switch` | ~/.edom | have |  |
| `C-c s` | `terminal-insert` | my/ghostel-split-below | `terminal-split-below` | ~/.edom | have |  |
| `C-c v` | `terminal-insert` | my/ghostel-split-right | `terminal-split-right` | ~/.edom | have |  |
| `C-c "` | `terminal-insert` | my/ghostel-split-below | `terminal-split-below` | core | have |  |
| `C-c %` | `terminal-insert` | my/ghostel-split-right | `terminal-split-right` | core | have |  |
| `C-c k` | `terminal-insert` | my/ghostel-kill | `terminal-kill` | ~/.edom | have |  |
| `C-c w` | `terminal-insert` | evil-window-map | the `SPC w` keys | ~/.edom | have | `(keymap-set terminal-insert "C-c w" evil-window-map)`: a key bound to evil's window map (decision 0145). |
| `C-c SPC` | `terminal-insert` | the leader | the `SPC` keys | core | have | edom's `evil-leader-alt-key`, also in the global map (decision 0142). |
| `M-h` | `terminal-insert` | my/window-left | `windmove-left` | ~/.edom | have | And `M-j`, `M-k`, `M-l`. |
| `M-l` | `terminal-insert` | my/window-right | `windmove-right` | ~/.edom | have |  |
| `ESC` | `terminal-insert` | evil-ghostel--escape (with my/escape-programs) | `terminal-escape` | core | have | Leaves insert state when Claude Code or OpenCode runs (TERM-0022). |
| `ESC` | `terminal` | my/ghostel-normal-escape | `terminal-normal-escape` | core | have |  |
| `C-c e` | `terminal-insert` | my/ghostel-send-escape | `terminal-send-escape` | ~/.edom | have |  |
| `C-j` | `terminal` | my/ghostel-next-prompt | `terminal-next-prompt` | core | ported |  |
| `C-k` | `terminal` | my/ghostel-previous-prompt | `terminal-previous-prompt` | core | ported |  |
| `C-n` | `terminal` | my/next-thing | `terminal-next-prompt` | core | have |  |
| `C-p` | `terminal` | my/previous-thing | `terminal-previous-prompt` | core | have |  |
| `z =` | `normal` | jinx-correct | `jinx-correct` | core | ported | Suggestions, `@word` into edom's word list, `+word` for the session (decision 0030). Also `M-$` (global) and `]s`/`[s` (jinx-next, jinx-previous). |

## `search-and-completion.el`: vertico, consult, embark, company

| Key | Where | Owner's command | edom | Bound in | Status | Note |
|---|---|---|---|---|---|---|
| `<down>` | `minibuffer` | vertico-next | `minibuffer-next-candidate` | core | have |  |
| `<up>` | `minibuffer` | vertico-previous | `minibuffer-previous-candidate` | core | have |  |
| `j` | `minibuffer-normal` | my/vertico-next-or-self-insert | `minibuffer-next-candidate` | core | have |  |
| `k` | `minibuffer-normal` | my/vertico-previous-or-self-insert | `minibuffer-previous-candidate` | core | have |  |
| `C-. o` | `minibuffer` | embark-act | `embark-other-window` | core | different | `C-.` is a prefix of the actions (`o`, `w`, `d`, `r`, `k`, `E`), not a menu. |
| `C-;` | `minibuffer` | embark-dwim | `exit-minibuffer` | core | different | The default action is what `RET` does. |
| `C-c C-e` | `minibuffer` | embark-export | `embark-export` | core | have | Doom's key; also `C-. E`. Exports what the prompt shows, in its order (PICK-0014). |
| `C-c C-c`, `Z Z` | `wgrep` | wgrep-finish-edit | `wgrep-finish-edit` | wgrep package | have | In an exported search or list of lines: write the edits back. |
| `C-c C-k`, `Z Q` | `wgrep` | wgrep-abort-changes | `wgrep-abort-changes` | wgrep package | have | Throw the edits away. |
| `C-c C-d` (wgrep) | `wgrep` | wgrep-mark-deletion | `wgrep-mark-deletion` | wgrep package | have | Delete the file line when the edits are applied. |
| `g r` (`g` without evil) | `export` | — | `export-refresh` | core | ported | Run an exported search again; refused while wgrep has edits not applied. |
| `RET` | `file-prompt` | vertico-directory-enter | `exit-minibuffer` | core | have | A directory is entered, not visited. |
| `DEL` | `file-prompt` | vertico-directory-delete-char | `minibuffer-delete-char-or-directory` | core | ported | New command. Every prompt; the directory only in file names. |
| `M-DEL` | `file-prompt` | vertico-directory-delete-word | `minibuffer-delete-word-or-directory` | core | ported | New command. |
| `DEL` | `minibuffer` | vertico-directory-delete-char | `minibuffer-delete-char-or-directory` | core | ported |  |
| `M-A` | `minibuffer` | marginalia-cycle | `marginalia-cycle` | marginalia package | ported | Detailed, brief, none, per category for the session (decision 0058); an edom default. |
| `C-r` | `minibuffer` | consult-history | — | — | needs a feature | A picker over the prompt's history (`M-p`, `M-n` step through it). |
| `C-c h` | `global` | consult-history | — | — | needs a feature | As `C-r`. |
| `C-c m` | `global` | consult-mode-command | — | — | needs a feature | A picker of the commands of this buffer's layers. |
| `C-c k` | `global` | consult-kmacro | `consult-kmacro` | — | needs a feature | The command is there (`M-x consult-kmacro`, a picker of the last macro and the ring); `C-c` and a letter are the user's, so keys.rkt would bind it. |
| `C-x M-:` | `global` | consult-complex-command | — | — | n/a | No history of evaluated forms. |
| `C-x b` | `global` | consult-buffer | `switch-to-buffer` | core | have |  |
| `C-x 4 b` | `global` | consult-buffer-other-window | `switch-to-buffer-other-window` | core | have |  |
| `C-x 5 b` | `global` | consult-buffer-other-frame | `switch-to-buffer-other-frame` | core | have | A new frame showing the buffer (decision 0086). |
| `C-x r b` | `global` | consult-bookmark | `bookmark-jump` | core | have |  |
| `M-g e` | `global` | consult-compile-error | — | — | n/a | No compilation mode. |
| `M-g f` | `global` | consult-flymake | `lsp-diagnostics` | core | have |  |
| `M-g g` | `global` | consult-goto-line | `goto-line` | core | have |  |
| `M-g M-g` | `global` | consult-goto-line | `goto-line` | core | have |  |
| `M-g o` | `global` | consult-outline | `imenu` | ~/.edom | ported | edom's imenu lists the definitions and headings by language. |
| `M-g m` | `global` | consult-mark | — | — | needs a feature | A picker of marks. |
| `M-g k` | `global` | consult-global-mark | — | — | needs a feature | As `M-g m`, every buffer. |
| `M-g i` | `global` | consult-imenu | `imenu` | core | have |  |
| `M-g I` | `global` | consult-imenu-multi | — | — | needs a feature | imenu over the project's buffers. |
| `M-s d` | `global` | consult-find | `project-find-file` | ~/.edom | ported | **Changed**: was `search-directory`, which keeps `SPC s d`. |
| `M-s D` | `global` | consult-locate | — | — | n/a | No locate database on macOS by default. |
| `M-s g` | `global` | consult-grep | `project-search` | ~/.edom | ported | ripgrep. |
| `M-s G` | `global` | consult-git-grep | `project-search` | ~/.edom | ported | ripgrep honours `.gitignore`. |
| `M-s r` | `global` | consult-ripgrep | `project-search` | core | have |  |
| `M-s l` | `global` | consult-line | `search-lines` | core | have |  |
| `M-s L` | `global` | consult-line-multi | — | — | needs a feature | Line search over every buffer. |
| `M-s k` | `global` | consult-keep-lines | — | — | needs a feature | Filtering a buffer's lines. |
| `M-s u` | `global` | consult-focus-lines | — | — | needs a feature | Hiding lines (as folds). |
| `M-y` | `global` | consult-yank-pop | `yank-pop` | core | ported | Right after a yank, replaces it with the next older kill (Emacs's `yank-pop`); otherwise reads one, as `yank-from-kill-ring` does, consult-yank-pop's prompt. Leaves out what a password manager copied. |
| `C-.` | `normal` | embark-act | — | — | needs a feature | Actions on the thing at point. |
| `C-;` | `normal` | embark-dwim | — | — | needs a feature | As `C-.`. |
| `C-h B` | `global` | embark-bindings | — | — | needs a feature | A picker of the keys bound here. |
| `C-n` | `insert` | company-select-next | the completion popup's `C-n` | — | have | The LSP popup (LSP-0008): `C-n`, `C-p`, `RET`, `TAB`, `C-g`. |

## Language and notes modes (agda, helia, LSP)

| Key | Where | Owner's command | edom | Bound in | Status | Note |
|---|---|---|---|---|---|---|
| `g d` | `agda` | my-agda-goto-definition | `agda2-goto-definition-keyboard` | core | have | Sets the jump. Before a load (or after an edit), from the file and its imports, without Agda (AGDA-0018). |
| `C-c C-l` | `agda` | agda2-load | `agda2-load` | core | have | All of agda2-mode's `C-c` keys: `core/tests/agda.rs`. |
| `C-c C-SPC` | `agda` | agda2-give | `agda2-give` | core | have |  |
| `g d` | `helia` | helia-goto-definition | `helia-goto-definition` | core | have | helia-mode's keys: `packages/helia/tests/helia.rs`. |
| `C-c C-n` | `helia` | helia-notes-new | `helia-notes-new` | core | have |  |
| `C-c C-l` | `helia` | helia-insert-link | `helia-insert-link` | core | have |  |
| `g d` | `normal` | evil-goto-definition (eglot, xref) | `lsp-find-definition` | core | have |  |
| `K` | `normal` | evil-lookup (eldoc) | `lsp-hover` | core | have |  |
| `M-.` | `global` | xref-find-definitions | `lsp-find-definition` | core | have |  |
| `M-?` | `global` | xref-find-references | `lsp-find-references` | core | have |  |
| `M-,` | `global` | xref-go-back | `xref-go-back` | core | have | Back from the language server's and Agda's jumps. |

`typst.el` binds no keys (eglot with tinymist; edom's LSP client covers it). `tex.el`'s
evil-tex: have since 2026-11-16 in LaTeX buffers (EV-0028, EV-0029): the text objects
`ie` `ae` `ic` `ac` `im` `am` `id` `ad` `iS` `aS` `i^` `a^` `i_` `a_` `iq` `aq` `iQ` `aQ`, `]]` and
`[[`, `M-n`, the toggles `mtd` `mte` `mtm` `mtM` `mtc` (`m` with another character still
sets a mark), and evil-tex's surround pairs; not `iT`/`aT` or `mtS`.
`org.el`'s org-present keys and
`ein-setup.el`: n/a (Org and EIN are not planned, `porting.md`).

## evil-collection's magit and dired

The configuration turns on evil-collection for magit, forge, ediff and dired. These are its
keys that edom's small magit and dired have.

| Key | Where | Owner's command | edom | Bound in | Status | Note |
|---|---|---|---|---|---|---|
| `s` | `magit` | magit-stage | `magit-stage` | core | have |  |
| `u` | `magit` | magit-unstage | `magit-unstage` | core | have |  |
| `S` | `magit` | magit-stage-modified | `magit-stage-modified` | core | have |  |
| `U` | `magit` | magit-unstage-all | `magit-unstage-all` | core | have |  |
| `x` | `magit` | magit-discard | `magit-discard` | core | have |  |
| `c` | `magit` | magit-commit | `magit-commit` | core | ported | A menu (VC-0007): `c` commit, `e` extend, `a` amend, `w` reword, `f` fixup, `s` squash, `F` and `S` instant; `-a`, `-e`, `-n`, `-R`, `-s`, `=A`. |
| `d` | `magit` | magit-diff | `magit-diff` | core | ported | magit's diff menu with its arguments (kept per repository): `d` dwim, `r` range (`A..B`, `A...B`, one revision; the log's region), `p` paths, `u` unstaged, `s` staged, `w` worktree, `c` commit, `t` stash. |
| `D` | `magit` | magit-diff-refresh | `magit-diff-refresh` | core | ported | The shown diff's arguments; `g` refresh, `s` set defaults, `t` refine, `+`, `=`, `0` context. |
| `+` | `magit` | magit-diff-more-context | `magit-diff-more-context` | core | ported |  |
| `=` | `magit` | magit-diff-less-context | `magit-diff-less-context` | core | ported | evil-collection's key for magit's `-`. |
| `0` | `magit` | evil-beginning-of-line | `evil-beginning-of-line` | core | have | evil-collection leaves `0` to evil; `M-x magit-diff-default-context` resets the context. |
| `g d` | `magit` | magit-jump-to-diffstat-or-diff | `magit-jump-to-diffstat-or-diff` | core | ported | evil-collection's key for magit's `j`. |
| `C-RET` | `magit` | magit-diff-visit-worktree-file | `magit-diff-visit-worktree-file` | core | ported |  |
| `F` | `magit` | magit-pull | `magit-pull` | core | ported | `p`, `u`, `e`; `-f`, `-r`, `-A`, `-F`. |
| `P` | `magit` | magit-push | `magit-push` | core | ported | `p`, `u`, `e`, `o`, `T`, `t`; `-f`, `-F`, `-h`, `-n`, `-u`, `-t`. |
| `p` | `magit` | magit-push | `magit-push` | core | ported | evil-collection binds `p` too. |
| `f` | `magit` | magit-fetch | `magit-fetch` | core | ported | `p`, `u`, `e`, `a`, `o`; `-p`, `-t`, `-F`. |
| `l` | `magit` | magit-log | `magit-log` | core | ported | `l`, `h`, `o`, `L`, `b`, `a`; `-n`, `-A`, `-F`, `-G`, `-S`, `-m`, `-p`, `-D`. |
| `g r` | `magit` | magit-refresh | `edom-vc-refresh` | core | have |  |
| `RET` | `magit` | magit-visit-thing | `edom-vc-visit` | core | have |  |
| `q` | `magit` | magit-mode-bury-buffer | `edom-vc-quit` | core | have |  |
| `C-j` | `magit` | magit-section-forward | `section-forward` | core | ported |  |
| `C-k` | `magit` | magit-section-backward | `section-backward` | core | ported |  |
| `b` | `magit` | magit-branch | `magit-branch` | core | ported | `b`, `l`, `c`, `s` spin-off, `n`, `m` rename, `X` reset, `x` delete (evil-collection's keys). |
| `r` | `magit` | magit-rebase | `magit-rebase` | core | ported | `p`, `u`, `e`, `i` interactive list buffer, `m` edit, `k` drop, `f` autosquash; while rebasing `r` continue, `s` skip, `e` edit the list, `a` abort. |
| `m` | `magit` | magit-merge | `magit-merge` | core | ported | `m`, `n`, `s`; while merging `m` commit, `a` abort. |
| `z` | `magit` | magit-stash | `magit-stash` | core | ported | evil-collection-magit-use-z-for-folds is off. `z`, `i`, `x`, `a`, `p`, `k`, `l`, `v`, `b`. |
| `t` | `magit` | magit-tag | `magit-tag` | core | ported | `t` (with `-a`, a message buffer), `x` delete. |
| `A` | `magit` | magit-cherry-pick | `magit-cherry-pick` | core | ported | `A` pick, `a` apply; while picking `A`, `s`, `a`. |
| `_` | `magit` | magit-revert | `magit-revert` | core | ported | evil-collection's key for magit's `V`. `_` with a commit, `v` without. |
| `-` | `magit` | magit-revert-no-commit | `magit-reverse` | core | ported | On a commit it runs magit-revert-no-commit as before; on a hunk or file it reverses it in the working tree after a yes (magit-reverse, magit's `v` on a hunk). |
| `O` | `magit` | magit-reset | `magit-reset` | core | ported | evil-collection's key for magit's `X`. `m`, `s`, `h` (asks), `k`, `i`, `w`, `b`, `f`. |
| `?` | `magit` | magit-dispatch | `magit-dispatch` | core | ported |  |
| `h` | `magit` | magit-dispatch | `magit-dispatch` | core | ported |  |
| `a` | `magit` | magit-apply | `magit-apply` | core | ported | A stash at point is applied; a commit's changes without committing. |
| `RET` | `dired` | dired-find-file | `dired-find-file` | core | have |  |
| `-` | `dired` | dired-up-directory | `dired-up-directory` | core | have |  |
| `j` | `dired` | dired-next-line | `dired-next-line` | core | have |  |
| `k` | `dired` | dired-previous-line | `dired-previous-line` | core | have |  |
| `m` | `dired` | dired-mark | `dired-mark` | core | have |  |
| `u` | `dired` | dired-unmark | `dired-unmark` | core | have |  |
| `U` | `dired` | dired-unmark-all-marks | `dired-unmark-all-marks` | core | have |  |
| `t` | `dired` | dired-toggle-marks | `dired-toggle-marks` | core | have |  |
| `d` | `dired` | dired-flag-file-deletion | `dired-flag-file-deletion` | core | have |  |
| `x` | `dired` | dired-do-flagged-delete | `dired-do-flagged-delete` | core | have |  |
| `D` | `dired` | dired-do-delete | `dired-do-delete` | core | have |  |
| `R` | `dired` | dired-do-rename | `dired-do-rename` | core | have |  |
| `C` | `dired` | dired-do-copy | `dired-do-copy` | core | have |  |
| `+` | `dired` | dired-create-directory | `dired-create-directory` | core | have |  |
| `Y` | `dired` | dired-copy-filename-as-kill | `dired-copy-filename-as-kill` | core | have |  |
| `g r` | `dired` | revert-buffer | `revert-buffer` | core | have |  |
| `q` | `dired` | quit-window | `quit-window` | core | have |  |
| `% m` | `dired` | dired-mark-files-regexp | — | — | needs a feature | Regexp marks (`%`, `*`), sorting, wdired, chmod, chown, compress, symlinks. |

## majutsu-evil's keys

majutsu's transients are menus (VC-0007); the second key runs what the first opened.

| Key | Where | Owner's command | edom | Bound in | Status | Note |
|---|---|---|---|---|---|---|
| `?` | `jj` | majutsu-dispatch | `majutsu-dispatch` | core | ported |  |
| `r` | `jj` | majutsu-rebase | `majutsu-rebase` | core | ported | `s`, `r`, `b` pick what moves, then `RET`, `A` or `I` on the destination; `-ke`, `-kd`, `-p`, `-I`. |
| `s` | `jj` | majutsu-squash | `majutsu-squash` | core | ported | `s` into the parent, `t` into a change picked in the log; `-k`, `-u`, `-I`. No hunk selection. |
| `S` | `jj` | majutsu-split | `majutsu-split` | core | ported | `s` with the file at point or files read; `-p`. No hunk selection. |
| `a` | `jj` | majutsu-absorb | `majutsu-absorb` | core | ported | `a` from the change at point (the file at point only, on one). |
| `b` | `jj` | majutsu-bookmark | `majutsu-bookmark` | core | ported | `c`, `s`, `m`, `M`, `r`, `t`, `u`, `d`, `f`. |
| `X` | `jj` | majutsu-op-transient | `majutsu-op-transient` | core | ported | `l` the operation log (`u` restore, `r` revert at point there), `u`, `r`, `R`, `V`. |
| `L` | `jj` | majutsu-log-transient | `majutsu-log-transient` | core | ported | `-r` revset, `-n` limit, `g` reads the log with them. |
| `R` | `jj` | majutsu-restore | `majutsu-restore` | core | ported | The file at point or the whole change, after a yes. |

## Evil defaults edom lacks

Not bound by the configuration but part of evil, so part of the owner's habits. None was
ported here; each is small to medium. `*` and `#` (search for the word at point), `q` and
`@` (keyboard macros, there now: docs/spec/input/kmacro.md), `"` and Vim's registers with
`C-r` in insert state and prompts, `:registers` and `@:` (there now: docs/spec/input/evil.md
R110 to R128; keys.rkt binds none of `"`, `@`, `C-r`, so nothing clashes), `z z`, `z t`, `z b` (scroll point to the middle, top, bottom), `H`,
`M`, `L` (top, middle, bottom of the window), `C-e` and `C-y` (scroll a line), `C-f` and `C-b` (scroll a page), `Z Z`
and `Z Q` (the commands exist for `:x` and `:q!`), `C-a` and `C-x` (add to the number at
point), `R` (replace state), `=` (indent), `g v`, `g i`, `g ;`, `&`, `C-^`.

## edom bindings that shadow the owner's habits

- `A` in the jj log is new-after, where the owner's configuration has agent-review.
- `z o`, `z c`, `z a`, `z R`, `z M` fold in the jj views only, as the owner's packages.el
  binds them; in magit's views `z` is the stash menu (VC-0007), as evil-collection has it.
- The process buffer is on `` ` `` in normal state (evil-collection and majutsu-evil), `$`
  with evil off.
- `<f5>` on pages reloads, as browsers do, where the owner's `<f5>` rotates themes;
  `SPC c t n` and `SPC c t p` go through the themes everywhere, `SPC h t` picks one.
- `b` in normal state on a page jumps to a bookmark (decision 0024), where evil's `b`
  goes back a word; on a page there is no text to move in.
- `SPC TAB d` closes the workspace with its buffers; tab-bar's close keeps the buffers.
- `<next>` and `<prior>` scroll a line per key instead of the owner's continuous scroll.
- In `*Bookmarks*` (decision 0031), evil-collection-style keys over evil's: `d`, `u`, `x`
  (flag, unflag, delete flagged), `r`, `e`/`R` (place), `K` (keyword; `k` stays up), `w`
  (copy URL), `o` (other window), `i` (edit the list as text), `C-k`/`C-j` (move the
  bookmark up or down the whole list; the owner's `M-j`/`M-k` window keys are left
  alone), `RET`. The list is flat (decision 0034), so there is no `S` sort toggle.
- With evil off, `C-a`/`C-e` (and `<home>`/`<end>`) in visual-line-mode go to the ends of
  screen rows, as Emacs's visual-line-mode remaps them (EN-0008).
- `C-\` is toggle-input-method (Emacs's default), which the input-method work owns.
- PDF buffers (WV-0054) have keys of their own, as pdf-tools with evil-collection's map
  has, with motions over the PDF's text. Normal and visual state: `h j k l` (and the
  arrows), `w W b B e E`, `0 ^ $` (`<home>`, `<end>`), `g g` and `G` (with a count: that
  page), `{ }` (paragraphs; in visual state `}` goes to the paragraph's end), `H M L`
  (lines in view; on pages `H` and `L` are back and forward), `C-d C-u C-f C-b`
  (`<next>`, `<prior>`), `/ ? n N`. Normal state: `v V C-v` (visual by characters, lines,
  a rectangle), `J`/`K` next and previous page, `g p` go to page (and `:N`), `+ - =`
  zoom in, out, fit width, `S` continuous or one page at a time, `g m` midnight mode,
  `RET` follow the link under the cursor, `C-o` back to the page a PDF came from, `ESC`
  clears the matches. Visual state: `y` copies, `o` exchanges the ends, `ESC`/`C-g` stop.
  Every state: `s-c` copies, `s-=`, `s--`, `s-0` zoom, `M-<left>` back. With evil off
  (`pdf/emacs`): `C-n C-p C-f C-b M-f M-b C-a C-e M-< M-> M-{ M-}`, `C-v`/`M-v` scroll,
  `n`/`p` pages, `M-g g` go to page, `C-SPC` select, `M-w` copy, `C-x C-x` exchange,
  `C-s`/`C-r` search, `C-c C-r m` midnight, `l` back, `RET` follow.
- On web pages, `{` and `}` in normal state (`web/normal`) move the page's cursor by
  paragraphs (block-level text elements: `p`, `li`, headings, `pre`, `blockquote`, table
  cells, `dd`, ...), where before they fell through to evil's paragraph motions over the
  page's hidden mirror text and moved nothing visible. In `web/visual` they now move the
  selection's end by those same elements (`}` to the paragraph's end) instead of
  WebKit's `Selection.modify` paragraphs.
- Changed by this comparison, to follow the configuration: `s-q` (now does nothing; it
  quit), `M-s d` (now finds files; it searched the directory, still on `SPC s d`), `C-n`
  and `C-p` in normal and visual state (evil's line motions, so counts and operators work).
  Added: `C-x C-c` quits, so there is still a quit key with evil off.

Keys edom has on the leader that the configuration does not (`SPC g b` magit's blame and
`SPC g l` the log of the file, which the configuration reaches only through `M-x`,
`SPC o u` browse-url, `SPC o s` share and `SPC o a` share-airdrop,
`SPC c t b` and `SPC c t B` the blocker, `SPC h b` blocker status, `SPC t a` and `SPC t d`
terminal sessions, `SPC t r` terminal-remote and `SPC t R` terminal-rename, and the
`SPC p e` prefix, labelled `envrc`, for envrc.el's commands: `SPC p e a` envrc-allow,
`SPC p e d` envrc-deny, `SPC p e r` envrc-reload, `SPC p e R` envrc-reload-all, `SPC p e l`
envrc-show-log) take no key the owner uses. The owner's packages.el turns on
`envrc-global-mode` and binds no prefix for `envrc-command-map`, so nothing is bound
globally; `packages/envrc/tests/envrc.rs` checks the leader keys (SEC-0012). Since decision 0035
all of these are bound by the owner's `keys.rkt` (`~/.edom`), not by edom's core, as are
`SPC q r` (`reload-init`), `s-o` (`browse-url`) and `s-O` (`browse-url-new-buffer`, also
on pages, in page fields and in terminals' insert state).

## Where each key is bound (decision 0035)

edom's core binds its own defaults: evil's and Emacs's standard keys, the mode-local keys,
macOS's Command keys and a doom-like leader map (`SPC SPC`, `SPC .`, `SPC ,`, `SPC :`,
`SPC x`, `SPC u`, `SPC RET`, `SPC b` b d k [ ] l r m M, `SPC f` r s S y, `SPC h` k f m w e t,
`SPC w`, `SPC p` p f, `SPC s` s p d i, `SPC g g`, `SPC TAB` TAB n d r [ ] 1-9, `SPC q q`).
The rest of the keys above that the owner's Emacs configuration gave edom, and which the
core bound until 2026-11-17, are in `~/dotfiles/edom/keys.rkt`: the rest of the leader
map, `s-h` `s-l` `s-j` `s-k` (also in terminals' and pages' insert state), `s-H` `s-L`,
`M-h` `M-j` `M-k` `M-l` (motion state; windmove in terminals' and pages' insert state),
`SPC q f` (`delete-frame`; a new frame is aerospace's `alt-c`, WIN-0019),
`C-n` `C-p`, `s-q` (`ignore`), `<f5>` `S-<f5>` `C-<f5>` `M-<f5>`, `M-g o`, `M-s d` `M-s g`
`M-s G`, `s-d` on pages. A fresh edom without an init file has none of them; `s-q` then
quits.

## edom's defaults: the macOS Command keys

Not the owner's configuration: macOS conventions that every edom has
(`core/src/command_keys.rs`, `core/tests/command_keys.rs`). edom has no Emacs region, so
with evil off nothing is ever selected: `s-c` and `s-x` say so. On web pages the
page's own bindings stay (`web-copy`, `web-paste`, `web-select-all`, `s-y` pastes, `s-x`
cuts in a field); `s-x` has nothing to cut in a page's normal state and copies the page's
selection in its visual state (`web-select-yank`), since a page's text cannot be cut.
`s-x` as `M-x` when nothing is selected is the owner's habit, not a macOS one: edom's
default is `cut-selection`, and his `~/.edom` binds
`cut-selection-or-execute-extended-command` on it (and `execute-extended-command` on it
in a terminal's insert state).

| Key | Where | Owner's command | edom | Bound in | Status | Note |
|---|---|---|---|---|---|---|
| `s-c` | `normal` | — | `copy-selection` | core | default | Nothing selected: copies nothing and says "Nothing selected". |
| `s-c` | `visual` | — | `copy-selection` | core | default | Copies the selection (char, line or block) to the kill ring and the clipboard and leaves visual state, as `y`. Yanks-only and concealed items as for `y`. |
| `s-c` | `minibuffer` | — | `copy-selection` | core | default | The input's visual selection, in normal state. |
| `s-c` | `global` | — | `copy-selection` | core | default | Evil off: nothing is selected. |
| `s-c` | `terminal-insert` | — | `copy-selection` | core | default | Kept from the program; nothing is selected while it has the keyboard. |
| `s-v` | `normal` | — | `paste-clipboard` | core | default | Before point, as `P`. |
| `s-v` | `visual` | — | `paste-clipboard` | core | default | Replaces the selection, as `p`. |
| `s-v` | `insert` | — | `paste-clipboard` | core | default | At the cursor, which ends after the text. |
| `s-v` | `minibuffer` | — | `paste-clipboard` | core | default | At the cursor. |
| `s-v` | `global` | — | `paste-clipboard` | core | default | At point. Read-only buffers say so. |
| `s-v` | `terminal` | — | `terminal-paste` | core | default | To the program, bracketed if it asked; several lines into a program that did not ask are asked about first. |
| `s-v` | `terminal-insert` | — | `terminal-paste` | core | default | As in normal state. |
| `s-x` | `normal` | execute-extended-command | `cut-selection-or-execute-extended-command` | ~/.edom | ported | `M-x` with nothing selected, as the owner has it. edom's default is `cut-selection`, which cuts nothing then and says "Nothing selected". |
| `s-x` | `visual` | execute-extended-command | `cut-selection-or-execute-extended-command` | ~/.edom | ported | Cuts the selection, as `d` (and as `cut-selection`); a terminal's scrollback and read-only buffers are copied, and the message says so. |
| `s-x` | `global` | execute-extended-command | `cut-selection-or-execute-extended-command` | ~/.edom | ported | Evil off: `M-x` unless the region is active. |
| `s-x` | `terminal-insert` | execute-extended-command | `execute-extended-command` | ~/.edom | ported | Kept from the program. edom's default there is `cut-selection`, which has nothing to cut. |
| `s-a` | `normal` | — | `select-whole-buffer` | core | default | Linewise visual state from the first line to the last; with evil off it says selecting needs evil. |

## edom's defaults: Emacs's frame keys and `C-x 8 RET`

Emacs's `C-x 5` keys and `insert-char`, edom defaults in the global layer as Emacs has them (decision 0086;
`core/src/frame.rs`, `core/tests/frames.rs`). A frame is an OS window of the one edom
(WIN-0018); a new one shows its buffer as a guest (WIN-0020).

| Key | Where | Owner's command | edom | Bound in | Status | Note |
|---|---|---|---|---|---|---|
| `C-x 5 2` | `global` | — | `make-frame` | core | default | Emacs's `make-frame-command`: a new frame on the current buffer. |
| `C-x 5 0` | `global` | — | `delete-frame` | core | default | The last frame quits, as `SPC q f` does. |
| `C-x 5 o` | `global` | — | `other-frame` | core | default | The next frame in the order they were made; a count goes that many, backwards when negative. |
| `C-x 5 f` | `global` | — | `find-file-other-frame` | core | default | A new frame visiting the file. |
| `C-x 5 C-f` | `global` | — | `find-file-other-frame` | core | default | As `C-x 5 f`. |
| `C-x 8 RET` | `global` | — | `insert-char` | core | default | A character by its Unicode name, with completion and marginalia's annotation, or by its code (decision 0087). |

## Commands without a key

- `describe-face` and `list-faces-display` (decision 0087), as in Emacs, have no key;
  doom's `SPC h F` would be the owner's to bind.

- `caffeinate`, `caffeinate-stop`, `caffeinate-status` (decision 0038) keep the Mac awake
  for a time, stop, and say the time left. The owner's configuration has no key for them
  (he ran `caffeinate` in a terminal) and the core binds none; his Lisp config can (for
  example `SPC o c`, free on the leader). A click on the mode line's `awake` part runs
  `caffeinate-status` and offers to stop.

## Needs a feature

What it would take, roughly, so the owner can choose.

| Keys | What | Estimate |
|---|---|---|
| `SPC h F` | Describe a face: the theme's faces by name, with their colours. | 2 hours |
| `SPC g r`, `SPC g R`, `A` in jj | agent-review over its `review` CLI: a review buffer with comments. | 3 days |
| `SPC m s`, `k`, `r` | SuperDirt: `sclang` in a process buffer, stopped and restarted. | 2 hours |
| `SPC m t`, `SPC m R` | Tidal: a GHCi REPL and tidal-mode's send-line keys. | 2 days |
| `SPC TAB s`, `SPC TAB l` | Save or restore the session now: the core needs the session file's path, which the shell holds. | 2 hours |
| `SPC TAB S` | Find the projects (`.git`, `.jj`) under a directory and remember them. | 2 hours |
| `z f` and vimish-fold's keys | Folds in text buffers (the vc views have their own). | 2 days |
| `C-r` in the minibuffer, `C-c h` | A picker over the prompt's history. | 2 hours |
| `C-c m` | A picker of the commands of this buffer's layers. | 2 hours |
| `C-c k` | Bind `consult-kmacro` in keys.rkt; the command, evil's `q` and `@` and Emacs's `C-x (` keys are there. | 1 minute |
| `M-g m`, `M-g k` | A picker of marks, then of every buffer's marks. | 2 hours |
| `M-g I`, `M-s L` | imenu and line search over every buffer of the project. | half a day |
| `M-s k`, `M-s u` | Keep or hide the lines that match, as you type. | 1 day |
| `C-.`, `C-;` outside the minibuffer | embark at point: actions on the file, URL or symbol at point. | 1 day |
| `C-h B` | A picker of the keys bound here, running the one chosen. | 2 hours |
| majutsu's hunk selection | `s` and `S` on hunks or lines: jj takes a selection only from a diff editor, which wants a terminal or a program edom would write. | 2 days |
| dired's `%`, `*`, sorting, wdired | The rest of dired (`porting.md`). | 1 to 2 days |
