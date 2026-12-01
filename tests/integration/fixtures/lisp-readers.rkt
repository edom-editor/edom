#lang control
;; Prompts from hooks, read-passwd, read-file-name, read-char and the interactive codes r, f
;; and c (decisions 0094, 0095), for tests/integration/tests/lisp_readers.rs.

;; ----- a hook function asks --------------------------------------------------------------

(define-minor-mode readers-mode "A mode whose hook asks.")
(define hook-answer "none")
(add-hook 'readers-mode-hook
          (lambda () (set! hook-answer (read-string "Why? "))))
(define-command readers-show-answer "Insert what the hook's prompt was answered."
  (insert hook-answer))
(keymap-set global-map "C-c a" readers-show-answer)

;; ----- the readers -------------------------------------------------------------------------

(define-command readers-password "Read a password and insert its length."
  (insert (number->string (string-length (read-passwd "Password: ")))))
(keymap-set global-map "C-c w" readers-password)

(define-command (readers-file name) #:interactive "fFile: "
  "Insert the name of an existing file."
  (insert name))
(keymap-set global-map "C-c f" readers-file)

(define-command (readers-char c) #:interactive "cKey: "
  "Insert the key typed, twice."
  (insert (string c c)))
(keymap-set global-map "C-c c" readers-char)

(define-command (readers-region start end) #:interactive "r"
  "Insert the region's bounds at the end."
  (goto-char (point-max))
  (insert (format "[%s %s]" start end)))
(keymap-set global-map "C-c r" readers-region)
