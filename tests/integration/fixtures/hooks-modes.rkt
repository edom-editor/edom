#lang control
;; Hooks and minor modes as Emacs's (decisions 0121 to 0126), for
;; tests/integration/tests/hooks_modes.rs, which loads this as an init file.

;;; A command named in a hook runs as one, in the hook's buffer: edom's own mode turned on
;;; in every buffer of text, as (add-hook 'text-mode-hook #'display-line-numbers-mode) does
;;; in Emacs.
(add-hook 'text-mode-hook #'display-line-numbers-mode)

;;; A hook function has the hook's buffer current: it reads its name and edits it, one undo
;;; step.
(define (stamp-opened)
  (save-excursion
    (goto-char (point-min))
    (insert (format "[%s]\n" (buffer-name)))))
(add-hook 'find-file-hook stamp-opened)

;;; A hook function that runs a command does not run post-command-hook again; a Lisp
;;; command a key ran runs it once, when it has ended.
(define commands-seen 0)
(define (count-command)
  (set! commands-seen (+ commands-seen 1))
  (when (< commands-seen 100)
    (run-command 'ignore)))
(add-hook 'post-command-hook count-command)

(define-command hooks-seen #:effect reversible
  "Insert how many commands post-command-hook saw."
  (insert (number->string commands-seen)))
(keymap-set global-map "C-c s" hooks-seen)

;;; A minor mode as Emacs's: its body runs in the command that turns it on or off, with the
;;; buffer current, and may edit and set the buffer's own values; then NAME-hook, then
;;; NAME-on-hook or NAME-off-hook, then #:after-hook.
(define events '())
(define (note! what) (set! events (cons what events)))

(define-minor-mode tidy-mode
  "Keep the buffer tidy."
  #:lighter " Tidy"
  #:after-hook (note! "after")
  (note! (if tidy-mode "body on" "body off"))
  (setq-local fill-column (if tidy-mode 40 '()))
  (when tidy-mode (insert "~")))

(add-hook 'tidy-mode-on-hook (lambda () (note! "on-hook")))
(add-hook 'tidy-mode-off-hook (lambda () (note! "off-hook")))

(define-command tidy-mark "Insert a mark." (insert "*"))
(define-command tidy-events #:effect reversible
  "Insert what the mode and its hooks saw."
  (insert (format "%s" (reverse events))))
(keymap-set global-map "C-c e" tidy-events)

;; Keys of the mode in evil's normal state, above evil's own (g j is evil's otherwise), by
;; the layer's name and with evil's evil-define-key.
(evil-define-key 'normal tidy-mode-map "g j" tidy-mark)
(evil-define-key 'normal tidy-mode-map "g k" tidy-mark)
;; And with evil off, in the mode's own keymap, above the major mode's.
(keymap-set tidy-mode-map "C-c m" tidy-mark)

;; A global mode on from the start, with its keymap given as Emacs's list of bindings.
(define-minor-mode tidy-global-mode
  "On everywhere from the start."
  #:global #t
  #:init-value #t
  #:keymap '(("C-c g" . tidy-mark)))

;;; Emacs's name of a native mode's keymap binds in its layer.
(keymap-set dired-mode-map "C-c e" tidy-events)

;;; A registration the core refuses is said in *Messages*, with this file and line.
(keymap-set no-such-layer-map "C-c x" tidy-events)
