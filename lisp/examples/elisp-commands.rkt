#lang elisp-lite
;;; elisp-commands.rkt --- commands written in Elisp on top of s.el and dash.el

;; MTS criterion 3: a command implemented in elisp-lite that calls into a loaded third-party
;; Elisp library and edits the buffer from a key binding.
;;
;; The libraries are GPL and are not committed. Fetch them with
;;   nix develop -c scripts/fetch-elisp.sh

(defconst edom-root
  (or (getenv "EDOM_ROOT")
      (expand-file-name "../.." (file-name-directory load-file-name)))
  "The repository root, where third_party/ lives.")

(defun edom-third-party-directory (name)
  "Return the directory of the fetched library NAME, or nil if it is absent."
  (let ((dir (expand-file-name (concat "third_party/" name) edom-root)))
    (if (file-exists-p (expand-file-name (concat name ".el") dir))
        dir)))

(let ((dir (edom-third-party-directory "s")))
  (unless dir
    (error "s.el not found under %s; run `nix develop -c scripts/fetch-elisp.sh` first"
           (expand-file-name "third_party" edom-root)))
  (add-to-list 'load-path dir))

(require 's)

(defun edom-word-bounds ()
  "Return (START . END) of the word at or immediately before point, or nil."
  (save-excursion
    (skip-chars-backward "[:alnum:]")
    (let ((start (point)))
      (skip-chars-forward "[:alnum:]")
      (if (< start (point))
          (cons start (point))))))

(defun snake-case-word (&optional n)
  "Replace the word at or immediately before point with its snake_case form.
With a numeric prefix argument N, convert N words: that one and the N-1
words after it.  Point ends after the last word converted, except that a
single word that is already in snake_case leaves point where it was.  If
fewer than N words remain, convert those.  If N is zero or negative, do
nothing."
  (interactive "p")
  (let ((n (or n 1))
        (bounds (edom-word-bounds)))
    (unless bounds
      (user-error "No word at point"))
    (while (and bounds (> n 0))
      (let* ((word (buffer-substring-no-properties (car bounds) (cdr bounds)))
             (snake (s-snake-case word)))
        (unless (string= word snake)
          (goto-char (car bounds))
          (delete-region (car bounds) (cdr bounds))
          (insert snake))
        (setq n (1- n))
        (when (> n 0)
          ;; Continue from the end of this word to the start of the next one.
          (if (string= word snake)
              (goto-char (cdr bounds)))
          (skip-chars-forward "^[:alnum:]")
          (setq bounds (if (eobp) nil (edom-word-bounds))))))))

(global-set-key (kbd "C-c s") 'snake-case-word)

;; dash.el is optional: its command is defined only when the library loads.
(let ((dir (edom-third-party-directory "dash")))
  (when dir
    (add-to-list 'load-path dir)))

(when (require 'dash nil t)
  (defun reverse-words-line ()
    "Reverse the order of the whitespace-separated words on the current line."
    (interactive)
    (let* ((start (line-beginning-position))
           (end (line-end-position))
           (words (split-string (buffer-substring-no-properties start end))))
      (when (cdr words)
        (goto-char start)
        (delete-region start end)
        (insert (apply #'concat
                       (-interpose " " (--reduce-from (cons it acc) nil words)))))))

  (global-set-key (kbd "C-c d") 'reverse-words-line))
