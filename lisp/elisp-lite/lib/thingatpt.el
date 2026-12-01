;;; thingatpt.el --- the thing at point, for elisp-lite  -*- lexical-binding: t -*-

;; Written from the Emacs Lisp Reference Manual ("Buffer Contents": `thing-at-point') and
;; the documented interface of thingatpt: a THING is a symbol; its bounds come from its
;; `bounds-of-thing-at-point' property, or from moving over it with its `forward-op'
;; property or `forward-THING'. Things that need sexp motion (`sexp', `list', `defun')
;; fail as `forward-sexp' does (C-22 round 2).

(defvar thing-at-point-provider-alist nil
  "Elements (THING . FUNCTION): FUNCTION returns the THING at point, or nil.")

(defvar forward-thing-provider-alist nil
  "Elements (THING . FUNCTION): FUNCTION, called with a count, moves over that many
THINGs and returns non-nil, or returns nil if it does not know how.")
(defvar bounds-of-thing-at-point-provider-alist nil
  "Elements (THING . FUNCTION): FUNCTION returns the bounds (START . END) of the THING at
point, or nil.")

(defun edom--thing-provided (alist thing &rest args)
  "The first non-nil value of the functions ALIST gives for THING, called with ARGS."
  (let ((found nil))
    (while (and alist (not found))
      (when (eq (car (car alist)) thing)
        (setq found (apply (cdr (car alist)) args)))
      (setq alist (cdr alist)))
    found))

(defun forward-thing (thing &optional n)
  "Move over N (default 1) THINGs, backward when N is negative. The motion is a provider's
in `forward-thing-provider-alist', THING's `forward-op' property, or the function
`forward-THING'."
  (let ((count (or n 1)))
    (or (edom--thing-provided forward-thing-provider-alist thing count)
        (let ((motion (get thing 'forward-op)))
          (unless motion
            (setq motion (intern-soft (concat "forward-" (symbol-name thing)))))
          (unless (functionp motion)
            (error "No way to move over a %s is known" thing))
          (funcall motion count)))))

(defun edom--thing-step (thing forward)
  "Move over one THING, forward if FORWARD, with THING's `end-op' or `beginning-op' when
it has one. Non-nil if that went somewhere: point moved and, going forward, a motion
that returned nil did not just run into the end of the buffer (searches that find
nothing do that). Backward motions often return nil either way, so only their moving
counts."
  (let* ((from (point))
         (op (get thing (if forward 'end-op 'beginning-op)))
         (result (condition-case nil
                     (if op (progn (funcall op) t) (forward-thing thing (if forward 1 -1)))
                   (error 'failed))))
    (and (not (eq result 'failed))
         (/= (point) from)
         (or result (not forward) (not (eobp))))))

(defun edom--thing-span (thing start forward)
  "The span (BEG . END) of the THING reached by moving from START, first forward if
FORWARD (then back to its beginning) or first back (then on to its end), or nil."
  (save-excursion
    (goto-char start)
    (when (edom--thing-step thing forward)
      (let ((far (point)))
        (when (edom--thing-step thing (not forward))
          (let ((near (point)))
            (if forward (cons near far) (cons far near))))))))

(defun bounds-of-thing-at-point (thing)
  "The bounds (START . END) of the THING at point, or nil. Point may be anywhere in it or
just after it. A provider in `bounds-of-thing-at-point-provider-alist' or THING's
`bounds-of-thing-at-point' property can say; otherwise THING is moved over."
  (let ((here (point)))
    (or (edom--thing-provided bounds-of-thing-at-point-provider-alist thing)
        (let ((fn (get thing 'bounds-of-thing-at-point)))
          (and fn (funcall fn)))
        (unless (get thing 'bounds-of-thing-at-point)
          ;; Point at or in a thing: the one ahead of it, if it starts by here.
          (let ((ahead (edom--thing-span thing here t)))
            (if (and ahead (<= (car ahead) here) (< here (cdr ahead)))
                ahead
              ;; Point just after a thing, or at its end: the one behind it.
              (let ((behind (edom--thing-span thing here nil)))
                (and behind (<= (car behind) here) (<= here (cdr behind))
                     (< (car behind) (cdr behind))
                     behind))))))))

(defun thing-at-point (thing &optional no-properties)
  "The THING at point as a string (or what THING's `thing-at-point' property or a
provider in `thing-at-point-provider-alist' returns), or nil. NO-PROPERTIES drops the
text properties of a string result."
  (let ((value (or (edom--thing-provided thing-at-point-provider-alist thing)
                   (let ((fn (get thing 'thing-at-point)))
                     (if fn (funcall fn)
                       (let ((span (bounds-of-thing-at-point thing)))
                         (and span (buffer-substring (car span) (cdr span)))))))))
    (if (and no-properties (stringp value))
        (substring-no-properties value)
      value)))

(defun beginning-of-thing (thing)
  "Go to the start of the THING at point; an error if there is none."
  (let ((span (bounds-of-thing-at-point thing)))
    (unless span (error "There is no %s here" thing))
    (goto-char (car span))))
(defun end-of-thing (thing)
  "Go to the end of the THING at point; an error if there is none."
  (let ((span (bounds-of-thing-at-point thing)))
    (unless span (error "There is no %s here" thing))
    (goto-char (cdr span))))

(defun thing-at-point-looking-at (regexp &optional distance)
  "Non-nil if point is in a match of REGEXP starting at most DISTANCE before it (default
the line); the match data is that match's."
  (let* ((old (point))
         (from (max (point-min) (if distance (- old distance) (line-beginning-position))))
         (to (min (point-max) (if distance (+ old distance) (line-end-position))))
         (found nil))
    (save-excursion
      (goto-char from)
      (while (and (not found) (<= (point) old) (re-search-forward regexp to t))
        (if (and (<= (match-beginning 0) old) (<= old (match-end 0)))
            (setq found (match-data))
          (goto-char (1+ (match-beginning 0))))))
    (when found (set-match-data found) t)))

;;;; Things.

(defun edom--symbol-char-p (char)
  "Non-nil if CHAR has word or symbol syntax."
  (and char (memq (char-syntax char) '(?w ?_))))

(defun forward-symbol (arg)
  "Move over ARG symbols, runs of word and symbol characters (backward if ARG is
negative). Nil if the buffer ran out first, at whose edge point then is."
  (let ((found t))
    (while (and found (> arg 0))
      (while (and (not (eobp)) (not (edom--symbol-char-p (char-after))))
        (forward-char 1))
      (if (eobp)
          (setq found nil)
        (while (edom--symbol-char-p (char-after)) (forward-char 1)))
      (setq arg (1- arg)))
    (while (and found (< arg 0))
      (while (and (not (bobp)) (not (edom--symbol-char-p (char-before))))
        (backward-char 1))
      (if (bobp)
          (setq found nil)
        (while (edom--symbol-char-p (char-before)) (backward-char 1)))
      (setq arg (1+ arg)))
    found))

(defun forward-whitespace (arg)
  "Move to the end of the next stretch of white space, ARG times (to the start of the
previous one, backward, when ARG is negative). A newline is a stretch by itself;
otherwise a stretch is spaces and tabs. Nil if the buffer ran out first."
  (let ((moved t))
    (while (and moved (/= arg 0))
      (if (> arg 0)
          (progn
            (skip-chars-forward "^ \t\n")
            (cond ((eobp) (setq moved nil))
                  ((eq (char-after) ?\n) (forward-char 1))
                  (t (skip-chars-forward " \t")))
            (setq arg (1- arg)))
        (skip-chars-backward "^ \t\n")
        (cond ((bobp) (setq moved nil))
              ((eq (char-before) ?\n) (backward-char 1))
              (t (skip-chars-backward " \t")))
        (setq arg (1+ arg))))
    moved))

(put 'line 'beginning-op (lambda () (beginning-of-line)))
(put 'line 'end-op (lambda () (forward-line 1)))
(put 'line 'bounds-of-thing-at-point
     (lambda () (cons (line-beginning-position)
                      (min (point-max) (1+ (line-end-position))))))

(defun edom--thing-by-regexp (regexp reach)
  "A function giving the bounds of the match of REGEXP around point, looking at most
REACH characters either side, for a thing's `bounds-of-thing-at-point' property."
  (lambda ()
    (when (thing-at-point-looking-at (if (symbolp regexp) (symbol-value regexp) regexp)
                                     reach)
      (cons (match-beginning 0) (match-end 0)))))

;; An address: a local part that does not start with a dot, an at sign, and a domain of
;; dot-separated labels, optionally in angle brackets.
(defconst thing-at-point-email-regexp
  (let ((local "[[:alnum:]_%+=-]+\\(?:[.][[:alnum:]_%+=-]+\\)*")
        (domain "[[:alnum:]_-]+\\(?:[.][[:alnum:]_-]+\\)+"))
    (concat "<?" local "@" domain ">?"))
  "A regexp for an email address, the `email' thing.")
(put 'email 'bounds-of-thing-at-point
     (edom--thing-by-regexp 'thing-at-point-email-regexp 500))

;; A UUID: 32 hexadecimal digits in groups of 8, 4, 4, 4 and 12, joined by hyphens.
(defconst thing-at-point-uuid-regexp
  (concat "\\<"
          (mapconcat (lambda (n) (format "[[:xdigit:]]\\{%d\\}" n)) '(8 4 4 4 12) "-")
          "\\>")
  "A regexp for a UUID, the `uuid' thing.")
(put 'uuid 'bounds-of-thing-at-point
     (edom--thing-by-regexp 'thing-at-point-uuid-regexp 36))

;; A decimal number: an optional minus, digits, and optionally a point and more digits.
(defconst edom--decimal-regexp "-?[0-9]+\\(?:[.][0-9]*\\)?")
(defun number-at-point ()
  "The number at point: decimal (with a sign and a fraction), or hexadecimal as 0xFF or
#xFF; nil if there is none."
  (cond ((thing-at-point-looking-at "\\(0x\\|#x\\)\\([[:xdigit:]]+\\)" 500)
         (string-to-number (match-string 2) 16))
        ((thing-at-point-looking-at edom--decimal-regexp 500)
         (string-to-number (match-string 0)))))
(put 'number 'thing-at-point #'number-at-point)
(put 'number 'bounds-of-thing-at-point (edom--thing-by-regexp edom--decimal-regexp 500))

(defun symbol-at-point ()
  "The symbol at point, interned, or nil."
  (let ((s (thing-at-point 'symbol t))) (and s (intern s))))
(defun word-at-point (&optional no-properties) (thing-at-point 'word no-properties))
(defun sentence-at-point (&optional no-properties) (thing-at-point 'sentence no-properties))

(defvar thing-at-point-file-name-chars "-@~/[:alnum:]_.${}#%,:"
  "Characters that may be part of a file name at point.")
(put 'filename 'bounds-of-thing-at-point
     (lambda ()
       (save-excursion
         (let* ((chars thing-at-point-file-name-chars)
                (beg (progn (skip-chars-backward chars) (point)))
                (end (progn (skip-chars-forward chars) (point))))
           (and (< beg end) (cons beg end))))))

;; A URL: a scheme, a colon and what follows up to white space or a delimiter, without the
;; punctuation that ends a sentence.
(defconst thing-at-point-url-regexp
  "\\<[a-zA-Z][-a-zA-Z0-9+.]*:[^][ \t\n\"<>(){}]+")
(defun thing-at-point-bounds-of-url-at-point (&optional _lax)
  (when (thing-at-point-looking-at thing-at-point-url-regexp 500)
    (let ((beg (match-beginning 0)) (end (match-end 0)))
      (save-excursion
        (goto-char end)
        (skip-chars-backward ".,;:!?'" beg)
        (setq end (point)))
      (let ((text (buffer-substring-no-properties beg end)))
        (and (string-match-p "\\`[a-zA-Z][-a-zA-Z0-9+.]*:[^/]\\|\\`[a-zA-Z][-a-zA-Z0-9+.]*://[^/]" text)
             (<= beg (point)) (<= (point) end)
             (cons beg end))))))
(put 'url 'bounds-of-thing-at-point #'thing-at-point-bounds-of-url-at-point)
(defun thing-at-point-url-at-point (&optional lax _bounds)
  (let ((b (thing-at-point-bounds-of-url-at-point lax)))
    (and b (buffer-substring-no-properties (car b) (cdr b)))))
(put 'url 'thing-at-point #'thing-at-point-url-at-point)

(provide 'thingatpt)
