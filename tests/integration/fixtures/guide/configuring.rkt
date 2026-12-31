#lang control
;;; configuring.rkt --- the smaller examples of docs/guide/02-configuring.md, loaded as an
;;; init file by tests/integration/tests/guides.rs.

;; ----- settings ---------------------------------------------------------------------------

(setopt candidate-rows 12)
(setopt edom-helia-author "Ada")          ; a package's setting, PACKAGE-NAME
(setopt prompt-placement "center")       ; or "above", "top", "side"; "bottom" by default
(setopt preview-placement "center")      ; the workspaces or buffers after a step to another
(setopt which-key-placement "above")     ; the keys that can come next
(setopt workspace-preview "strip")       ; the workspaces always at the top; or "row", "list", "none"

(define-command narrow-fill #:effect local
  "Fill at 60 columns in this buffer only."
  (setq-local fill-column 60))

(define-setting greeting "Hello" "What greet inserts." #:type string)

(define-command greet
  "Insert the greeting."
  (insert greeting))

(keymap-set global-map "C-c g" greet)
(keymap-set global-map "C-c f" narrow-fill)

;; ----- variables --------------------------------------------------------------------------

(define my-name "Ada" "The name sign inserts.")

(define-command sign
  "Insert my name."
  (insert "-- " my-name))

(keymap-set global-map "C-c s" sign)

;; ----- commands ---------------------------------------------------------------------------

(define-command (insert-twice text) #:interactive "sText: "
  "Insert TEXT twice."
  (insert text text))

(keymap-set global-map "C-c 2" insert-twice)

;; ----- hooks ------------------------------------------------------------------------------

(define opened 0 "How many files I opened.")
(define (count-opened buffer)
  (set! opened (+ opened 1)))
(add-hook 'find-file-hook count-opened)

(define-command say-opened #:effect local
  "Say how many files I opened."
  (message "%s files opened" opened))

(keymap-set global-map "C-c o" say-opened)

;; ----- modes ------------------------------------------------------------------------------

(define-minor-mode writing-mode
  "Keys for writing prose."
  #:lighter " Writing"
  (setq-local fill-column (if writing-mode 60 '())))
(keymap-set writing-mode-map "C-c w" fill-paragraph)
(evil-define-key 'normal writing-mode-map "g q" fill-paragraph)


;; ----- advice -----------------------------------------------------------------------------

(define (confirm-kill . args)
  (y-or-n-p "Kill this buffer? "))
(advice-add 'kill-current-buffer :before-while confirm-kill)

;; ----- packages from elsewhere ------------------------------------------------------------

(use-package rainbow
  #:source "github:someone/rainbow"
  #:pin "v0.3"
  #:commands (rainbow-mode)
  #:hook (prog-mode . rainbow-mode)
  #:custom (rainbow-depth 4))

(use-package scratchpad
  #:source "codeberg:someone/scratchpad"
  #:grants ((process "rg"))
  #:bind (("C-c p" . scratchpad-open)
          :map scratchpad-mode-map
          ("C-c C-c" . scratchpad-save)))

(use-package my-tools #:load-path "~/src/my-tools")

(setopt package-recipes '(("dash" "github:magnars/dash.el")
                          ("s" "github:magnars/s.el" "1.13.0")))
