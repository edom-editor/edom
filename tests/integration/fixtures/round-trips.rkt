#lang control
;; Heavy Lisp workloads for tests/integration/tests/lisp_round_trips.rs, which times them and
;; counts their round trips to the core (docs/design/measurements.md, decision 0064). The buffer is
;; lines of the same length, so that where line N starts is known without reading.

(define-package toy-round-trips
  #:version "0.1"
  #:description "Workloads that measure Lisp round trips")

(define (not-newline? c) (not (char=? c #\newline)))

;; Every line, as an Emacs command would read it: find its end, take its text.
(define-command bench-read-lines #:effect pure
  "Read every line one at a time; say how many and how many characters."
  (define limit (point-max))
  (let loop ([pos (point-min)] [lines 0] [chars 0])
    (define end (scan-forward not-newline? pos))
    (define text (buffer-substring pos end))
    (define lines* (add1 lines))
    (define chars* (+ chars (string-length text)))
    (if (>= end limit)
        (message "%s lines, %s characters" lines* chars*)
        (loop (add1 end) lines* chars*))))

;; The same, with the text read once.
(define-command bench-read-whole #:effect pure
  "Read the buffer at once and split it into lines."
  (define lines (string-split (buffer-substring (point-min) (point-max)) "\n" #:trim? #f))
  (message "%s lines, %s characters" (length lines) (foldl + 0 (map string-length lines))))

;; 1,000 edits: a mark at the start of every tenth line, the last first, so that the places
;; ahead do not move.
(define-command bench-edit-places #:effect reversible
  "Insert a mark at the start of every tenth line."
  ;; Positions are 1-based: the first newline is at the line's length plus one.
  (define width (scan-forward not-newline? (point-min)))
  (define lines (quotient (sub1 (point-max)) width))
  (let loop ([line (* 10 (quotient (sub1 lines) 10))] [n 0])
    (cond
      [(< line 0) (message "%s edits" n)]
      [else
       (goto-char (+ (point-min) (* line width)))
       (insert "*")
       (loop (- line 10) (add1 n))])))

;; 1,000 point queries and 1,000 char-after queries.
(define-command bench-queries #:effect pure
  "Ask for point 1,000 times and for 1,000 characters."
  (define limit (point-max))
  (define step (max 1 (quotient limit 1000)))
  (let loop ([i 0] [sum 0])
    (cond
      [(= i 1000) (message "%s queries, %s" (* 2 i) sum)]
      [else
       (define c (char-after (min (sub1 limit) (+ (point-min) (* i step)))))
       (loop (add1 i) (+ sum (point) (if (and c (char-alphabetic? c)) 1 0)))])))

;; An overlay with a face on every match, as a package that highlights does it: one search,
;; one overlay and its face for each match.
(define-command bench-overlay-matches #:effect local
  "Put an overlay with a face on every match of \"line\"; say how many."
  (goto-char (point-min))
  (let loop ([n 0])
    (cond
      [(re-search-forward "line" #f #t)
       (define o (make-overlay (match-beginning 0) (match-end 0)))
       (overlay-put o 'face 'highlight)
       (loop (add1 n))]
      [else (message "%s overlays" n)])))

;; 1,000 string-matches, each folding case as case-fold-search says.
(define-command bench-string-matches #:effect pure
  "Match a regexp against 1,000 strings; say how many matched."
  (let loop ([i 0] [n 0])
    (cond
      [(= i 1000) (message "%s of %s matched" n i)]
      [else
       (define s (string-append "Line " (number->string i)))
       (loop (add1 i) (if (string-match "^line [0-9]*5$" s) (add1 n) n))])))
