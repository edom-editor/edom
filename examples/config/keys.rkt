#lang control
;;; keys.rkt --- my keys for edom, after emacs/.emacs.d/keybinds.el
;;
;; edom's own keys (evil, Emacs's standard keys, the keys of dired, magit, jj, terminals and
;; pages, and a small doom-like leader map) are in the core. These are mine: the whole SPC
;; leader map as keybinds.el has it, Command and Option with h/j/k/l, the theme keys, the
;; consult keys of search-and-completion.el. docs/notes/owner-keys.md in edom lists every key and where
;; it is bound.
;;
;; (leader KEY COMMAND LABEL) binds SPC KEY; LABEL is what which-key shows.
;; (leader-group KEY LABEL) names a prefix.
;; (define-keys KEYMAPS KEY COMMAND ...) binds keys in one keymap or a list of them, and
;; (evil-define-key STATE KEYMAPS KEY COMMAND ...) in a keymap's part for an evil state.

;;; ============================================================
;;; Leader (general.el's my-leader-def)
;;; ============================================================

;; Universal argument
(leader "u" universal-argument "Universal argument")

;; Files
(leader "SPC" project-find-file "Project find file")
(leader "S-SPC" project-find-file-other-window "Project find file (new window)")
(leader "." find-file "Find file")
(leader ">" find-file-other-window "Find file (new window)")

;; Buffers and commands
(leader "," switch-to-buffer "Switch buffer")
(leader ":" execute-extended-command "M-x")
(leader "x" scratch-buffer "Open scratch buffer")
(leader "d" dired-jump "dired-jump")
(leader "?" project-search "Ripgrep search")

;; Config
(leader-group "c" "Configuration")
(leader-group "c n" "Configure Nix")
(leader-group "c e" "Configure edom")
(leader-group "c t" "Toggles")
(leader "c e i" edit-edom-init "Edit init")
(leader "c e k" edit-edom-keys "Edit keys")
(leader "c e c" edit-edom-commands "Edit commands")
(leader "c e p" list-packages "Packages")
(leader "c n f" edit-nix-flake "Edit Nix flake")
(leader "c n p" edit-nix-packages "Edit Nix packages")
(leader "c n r" nix-rebuild "Nix rebuild")
(leader "c t s" jinx-mode "spell check (jinx)")
(leader "c t v" visual-line-mode "visual-line-mode")
(leader "c t f" auto-fill-mode "auto-fill-mode")
;; edom's: themes and the content blocker beside the other toggles.
(leader "c t n" theme-next "Next theme")
(leader "c t p" theme-previous "Previous theme")
(leader "c t b" blocker-mode "Content blocker")
(leader "c t B" blocker-toggle-site "Content blocker on this site")

;; Search
(leader-group "s" "search")
(leader "s p" project-search "search project")
(leader "s d" search-directory "search directory")
(leader "s s" search-lines "search buffer")
(leader "s l" search-lines "search lines")
(leader "s g" project-search "grep")
(leader "s i" imenu "imenu")
(leader "s o" web-search "search the web (Kagi)")

;; edom's: open a URL or a search (s-o too).
(leader "o u" browse-url "Open URL")
;; edom's: share what the buffer shows (a page's URL, a PDF, the visited file) with the
;; share picker, or straight to AirDrop (to the iPad and iPhone).
(leader "o s" share "Share")
(leader "o a" share-airdrop "AirDrop")

;; Project
(leader-group "p" "Project")
(leader "p f" project-find-file "find file in project")
(leader "p p" project-switch "switch project")
;; envrc (packages.el binds no prefix for its command map; edom's SPC p e).
(leader-group "p e" "envrc")
(leader "p e a" envrc-allow "allow .envrc")
(leader "p e d" envrc-deny "deny .envrc")
(leader "p e r" envrc-reload "reload environment")
(leader "p e R" envrc-reload-all "reload all environments")
(leader "p e l" envrc-show-log "direnv log")

;; Evil window management: edom has the whole C-w map under SPC w.
(leader-group "w" "Evil window")

;; File management
(leader-group "f" "File Management")
(leader "f r" recent-files "Recent files")
(leader "f R" move-this-file "Move current file")
(leader "f D" delete-this-file "Delete current file")
(leader "f C" copy-this-file "Copy current file")
(leader "f y" copy-buffer-file-path "Copy file path")
(leader "f s" save-buffer "Save file")
(leader "f S" write-file "Save file as")

;; Buffer management
(leader-group "b" "Buffer")
(leader "b b" switch-to-buffer "Switch buffer")
(leader "b [" previous-buffer "Previous buffer")
(leader "b ]" next-buffer "Next buffer")
(leader "b d" kill-current-buffer "Kill buffer")
(leader "b k" kill-current-buffer "Kill buffer")
(leader "b l" evil-switch-to-windows-last-buffer "Switch to last buffer")
(leader "b r" revert-buffer "Revert buffer")
(leader "b R" rename-buffer "Rename buffer")
(leader "b K" kill-other-buffers-in-workspace "Kill other buffers (workspace)")
(leader "b C-k" kill-other-buffers "Kill other buffers (ALL workspaces)")
(leader "b y" copy-whole-buffer-to-clipboard "Copy buffer")
(leader "b e" eval-buffer "Eval buffer")
(leader "b B" switch-to-buffer-any-workspace "Buffer in ANY workspace (C-u: bring here)")
;; Bookmarks (SPC RET jumps).
(leader "b m" bookmark-set "Set bookmark")
(leader "b M" bookmark-delete "Delete bookmark")
(leader "b L" bookmark-bmenu-list "List bookmarks")
(leader "RET" bookmark-jump "Jump to bookmark")

;; Help
(leader-group "h" "Help")
(leader "h f" describe-function "describe-function")
(leader "h k" describe-key "describe-key")
(leader "h e" view-echo-area-messages "messages")
(leader "h c" describe-char "describe-char")
(leader "h o" describe-symbol "describe-symbol")
(leader "h m" describe-mode "describe-mode")
(leader "h w" where-is "where-is")
;; edom's: doom's load-theme, and the blocker's status.
(leader "h t" load-theme "load-theme")
(leader "h b" blocker-status "blocker status")

;; Terminal (multiplexer)
(leader-group "t" "Terminal")
(leader "t t" terminal "Default terminal")
(leader "t n" terminal-new "New terminal")
(leader "t o" terminal-other "Next/Other terminal")
(leader "t p" terminal-project "Project terminal")
(leader "t s" terminal-split-below "Split below")
(leader "t v" terminal-split-right "Split right")
(leader "t b" terminal-switch "Switch terminal")
(leader "t k" terminal-kill "Kill terminal")
;; edom's: terminal sessions that outlive edom, remote terminals.
(leader "t d" terminal-detach "Detach terminal")
(leader "t a" terminal-sessions "Attach to a session")
(leader "t r" terminal-remote "Remote terminal")
(leader "t R" terminal-rename "Rename terminal")
;; ghostel's keys (my/ghostel-*): C-c and a letter are mine, so edom leaves them to me
;; (edom decision 0146; its own are C-c C-t, C-c C-f, ...). C-c w is evil's window map, as
;; SPC w; C-c SPC, the leader, is edom's.
(define-keys vterm-mode-map
  "C-c c" terminal-new
  "C-c n" terminal-new
  "C-c o" terminal-other
  "C-c b" terminal-switch
  "C-c s" terminal-split-below
  "C-c v" terminal-split-right
  "C-c k" terminal-kill)
(evil-define-key 'insert vterm-mode-map
  "C-c c" terminal-new
  "C-c n" terminal-new
  "C-c o" terminal-other
  "C-c b" terminal-switch
  "C-c s" terminal-split-below
  "C-c v" terminal-split-right
  "C-c k" terminal-kill
  "C-c e" terminal-send-escape
  "C-c w" evil-window-map)

;; Version control
(leader-group "g" "VCS")
(leader "g g" magit-status "Git status")
(leader "g j" majutsu-log "jj log")
(leader "g J" majutsu-dispatch-global "jj dispatch")
(leader "g b" magit-blame-addition "blame")
(leader "g l" magit-log-buffer-file "log of this file")

;; LaTeX (the latex package): build, view, errors, PDF <-> source.
(leader-group "l" "LaTeX")
(leader "l c" TeX-command-master "Compile")
(leader "l a" TeX-command-run-all "Compile and view")
(leader "l v" TeX-view "View PDF")
(leader "l e" TeX-next-error "Next error")
(leader "l E" TeX-error-overview "All errors")
(leader "l k" TeX-kill-job "Stop compiling")
(leader "l o" TeX-recenter-output-buffer "Compile output")
(leader "l s" pdf-sync-backward-search "PDF → source")

;; Music / Tidal: nothing in edom yet.
(leader-group "m" "Music")

;; Tabs / Workspaces
(leader-group "TAB" "Tabs")
(leader "TAB TAB" workspace-switch "Switch tab")
(leader "TAB n" workspace-new "New tab")
(leader "TAB d" workspace-close "Close tab")
(leader "TAB r" workspace-rename "Rename tab")
(leader "TAB ]" workspace-next "Next tab")
(leader "TAB [" workspace-previous "Previous tab")
(leader "TAB 1" workspace-select "Tab 1")
(leader "TAB 2" workspace-select "Tab 2")
(leader "TAB 3" workspace-select "Tab 3")
(leader "TAB 4" workspace-select "Tab 4")
(leader "TAB 5" workspace-select "Tab 5")
(leader "TAB 6" workspace-select "Tab 6")
(leader "TAB 7" workspace-select "Tab 7")
(leader "TAB 8" workspace-select "Tab 8")
(leader "TAB 9" workspace-select "Tab 9")
(leader "TAB p" project-workspace "Open project workspace")
(leader "TAB k" workspace-close "Close workspace + buffers")
(leader "TAB b" switch-to-buffer "Buffer in this workspace")
(leader "TAB m" workspace-move-buffer "Move buffer to workspace")

;; Org: not in edom.
(leader-group "n" "Org")

;; Quit
(leader "q q" save-buffers-kill-terminal "Quit")
(leader "q r" reload-init "Reload config")
(leader "q R" restart-edom "Restart edom")
(leader "q f" delete-frame "Close frame")

;; Eval: the selection or the buffer, in the running control Lisp (C-x C-e: the last sexp).
(leader-group "e" "Eval")
(leader ";" eval-region "Eval region")
(leader "e r" eval-region "Eval region")
(leader "e b" eval-buffer "Eval buffer")

;; Notes (helianthus)
(leader-group "r" "Notes")
;; Navigation
(leader "r f" helia-notes-find "find / create entry")
(leader "r d" helia-goto-definition "go to definition")
(leader "r b" helia-backlinks "backlinks")
;; Creation
(leader "r t" helia-notes-new "new entry")
(leader "r c" helia-notes-capture "capture")
(leader "r i" helia-notes-insert "insert link (entry / URL)")
(leader "r l" helia-notes-append "append to entry")
(leader "r j" helia-notes-daily "daily note")
(leader "r T" helia-notes-todo-here "todo + transclude")
;; Queries
(leader "r a" helia-notes-agenda "agenda")
(leader-group "r q" "Query")
(leader "r q t" helia-notes-query-todos "todos (by tag)")
(leader "r q p" helia-notes-query-pending "pending")
(leader "r q i" helia-notes-query-in-progress "in-progress")
(leader "r q d" helia-notes-query-definitions "definitions")
(leader "r q a" helia-notes-query-all-todos "all todos (incl. done)")
(leader "r q g" helia-notes-query-by-tag "by tag")
(leader "r q x" helia-notes-query-by-kind "by kind")
(leader "r q q" helia-query "datalog query")
;; Actions
(leader "r s" helia-notes-sync "sync (sync.sh)")
(leader "r p" helia-preview "preview")
(leader "r B" helia-notes-preview-browser "preview in browser")
(leader "r h" helia-notes-add-tag "add tag")
(leader "r u" helia-notes-toggle-unlisted "show/hide agent-authored")
(leader "r D" helia-notes-set-due "set due date")
(leader "r P" helia-open-pdf "open PDF")
(leader "r x" helia-notes-cycle-status "cycle todo status")
(leader "r r" helia-notes-add-reference "add reference (DOI/arXiv/URL)")
(leader "r =" helia-format-buffer "format entry")
;; Visibility
(leader-group "r v" "visibility")
(leader "r v v" helia-notes-set-visibility "set visibility...")
(leader "r v p" helia-notes-visibility-public "public")
(leader "r v s" helia-notes-visibility-shared "shared")
(leader "r v c" helia-notes-visibility-collab "collab")
(leader "r v P" helia-notes-visibility-private "private")
(leader "r v a" helia-notes-visibility-agent "agent")
;; Server
(leader-group "r S" "Server")
(leader "r S s" helia-notes-serve-start "start server")
(leader "r S k" helia-notes-serve-stop "stop server")
(leader "r S r" helia-notes-serve-restart "restart server")
(leader "r S l" helia-notes-serve-status "server status")
(leader "r S b" helia-notes-build "build")

;;; ============================================================
;;; Spaces, buffers and windows on two modifiers
;;; ============================================================
;;   Command (Super)  h / l   previous / next workspace (H / L make one there)
;;                    j / k   next / previous buffer in this workspace
;;   Option (Meta)    h/j/k/l window left / down / up / right (into the next frame
;;                            at the edge of this one)
;;                    c       a new frame (OS window) on this buffer
;; Also while a terminal's program or a page has the keyboard (insert state there).

(define-keys global-map
  "s-h" workspace-left
  "s-l" workspace-right
  "s-j" next-buffer
  "s-k" previous-buffer)
(evil-define-key 'insert (vterm-mode-map xwidget-webkit-mode-map)
  "s-h" workspace-left
  "s-l" workspace-right
  "s-j" next-buffer
  "s-k" previous-buffer)
(define-keys global-map
  "s-H" workspace-new-left
  "s-L" workspace-new)

;; Normal, visual and operator-pending state (evil's motion state).
(define-keys evil-motion-state-map
  "M-h" evil-window-left
  "M-j" evil-window-down
  "M-k" evil-window-up
  "M-l" evil-window-right
  ;; my/next-thing and my/previous-thing: what the mode binds on C-n and C-p (sections,
  ;; prompts), else the next or previous line.
  "C-n" evil-next-line
  "C-p" evil-previous-line)
(evil-define-key 'insert (vterm-mode-map xwidget-webkit-mode-map)
  "M-h" windmove-left
  "M-j" windmove-down
  "M-k" windmove-up
  "M-l" windmove-right)

;;; ============================================================
;;; ui.el and search-and-completion.el
;;; ============================================================

;; Quit with SPC q q or C-x C-c only.
(define-keys global-map "s-q" ignore)

;; Fill as M-q does (aerospace takes alt-q): the paragraph, or those of the selection.
(define-keys global-map "s-f" fill-paragraph)

;; Themes: ef-themes' rotate, select, random, through edom's cycle (init.rkt sets it).
;; On a page <f5> reloads.
(define-keys global-map
  "<f5>" theme-next
  "S-<f5>" theme-previous
  "C-<f5>" load-theme
  "M-<f5>" theme-random)

;; consult's keys.
(define-keys global-map
  "M-g o" imenu
  "M-s d" project-find-file
  "M-s g" project-search
  "M-s G" project-search)

;;; ============================================================
;;; Browsing (as in Zen)
;;; ============================================================

;; Command-D bookmarks the page.
(define-keys xwidget-webkit-mode-map "s-d" bookmark-set)
(evil-define-key 'insert xwidget-webkit-mode-map "s-d" bookmark-set)
;; Command-O opens a URL or a search; with Shift, in a new buffer.
(define-keys (global-map xwidget-webkit-mode-map)
  "s-o" browse-url
  "s-O" browse-url-new-buffer)
(evil-define-key 'insert (xwidget-webkit-mode-map vterm-mode-map)
  "s-o" browse-url
  "s-O" browse-url-new-buffer)

;; Command-X: M-x when nothing is selected (edom's default is plain cut-selection).
(define-keys global-map "s-x" cut-selection-or-execute-extended-command)
(evil-define-key 'insert vterm-mode-map "s-x" execute-extended-command)
