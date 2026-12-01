#lang control
;;; commands.rkt --- small commands of my own, for keys.rkt

;; The files SPC c e opens: my edom config in ~/.edom.
(define-command edit-edom-init #:effect external
  "Edit init: visit ~/.edom/init.rkt."
  (run-command 'find-file "~/.edom/init.rkt"))

(define-command edit-edom-keys #:effect external
  "Edit keys: visit ~/.edom/keys.rkt."
  (run-command 'find-file "~/.edom/keys.rkt"))

(define-command edit-edom-commands #:effect external
  "Edit commands: visit ~/.edom/commands.rkt."
  (run-command 'find-file "~/.edom/commands.rkt"))

(define-command edit-nix-flake #:effect external
  "Edit Nix flake: visit ~/dotfiles/flake.nix."
  (run-command 'find-file "~/dotfiles/flake.nix"))

(define-command edit-nix-packages #:effect external
  "Edit Nix packages: visit ~/dotfiles/packages.nix."
  (run-command 'find-file "~/dotfiles/packages.nix"))

;; SPC c n r: rebuild and switch to this machine's configuration, as nix.el's nix-rebuild
;; does, on a terminal in ~/dotfiles so that sudo asks for the password there. edom asks
;; to trust ~/dotfiles the first time (trust-directory); while a rebuild runs, this shows
;; it again.
(define-command nix-rebuild #:effect external
  "Nix rebuild: run sudo darwin-rebuild switch on a terminal in ~/dotfiles."
  (run-command 'terminal-run "sudo darwin-rebuild switch" "~/dotfiles" "*nix-rebuild*"))
