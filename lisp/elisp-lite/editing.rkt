#lang racket/base
;; Primitives: buffers by name, markers, the mark and the region, the kill ring, columns and
;; transposing lines. Tier 1 of docs/design/decisions/elisp-lite.md (C-14): the parts of the manual's
;; "Buffers", "Markers", "The Mark", "The Region", "The Kill Ring", "Columns" and
;; "Transposition" that self-contained command packages use.
;;
;; All of this is Lisp-side state. Buffers made with `get-buffer-create` are in-memory
;; buffers that edom does not show; the mark, the region and the kill ring belong to
;; elisp-lite, not to edom's selection or clipboard (C-14 says why).

(require racket/list
         racket/string
         "core.rkt"
         "lists.rkt"
         "buffer.rkt"
         "regexp.rkt"
         (prefix-in api: "../runtime/api.rkt"))

(provide (protect-out call-with-some-current-buffer))

(define-error! 'mark-inactive "The mark is not active now")

;; ---------------------------------------------------------------------------------------------
;; Buffers by name

(define named-buffers (make-hash))          ; name -> backend
(define buffer-names (make-weak-hasheq))    ; backend -> name
(define killed-buffers (make-weak-hasheq))  ; backend -> #t

(define (live? b) (and (api:buffer-backend? b) (not (hash-ref killed-buffers b #f))))

;; The name of a buffer: its own for a named one; for the buffer a command runs in, the
;; core's name when a core is there.
(define (name-of b)
  (cond [(hash-ref buffer-names b #f)]
        [(temp-buffer? b) " *temp*"]
        [(and (eq? b (api:current-buffer-backend)) (api:current-tree-backend))
         (or (with-handlers ([exn:fail? (lambda (e) #f)])
               (api:buffer-name (api:current-buffer-id)))
             "*edom*")]
        [else "*edom*"]))

(define (find-buffer x)
  (cond [(api:buffer-backend? x) x]
        [(string? x) (hash-ref named-buffers x #f)]
        [(null? x) (api:current-buffer-backend)]
        [else (wrong-type 'stringp x)]))

(define (buffer-or-error x)
  (define b (find-buffer x))
  (unless (and b (live? b)) (signal 'error (list (format "No such live buffer ~a" x))))
  b)

(defprim (bufferp x) (bool (api:buffer-backend? x)))
(defprim (buffer-live-p x) (bool (live? x)))
(defprim (get-buffer x) (or (find-buffer x) '()))
(defprim (get-buffer-create name . _)
  (or (find-buffer name)
      (let ([b (make-temp-buffer)])
        (hash-set! named-buffers name b)
        (hash-set! buffer-names b name)
        b)))
(defprim (generate-new-buffer-name name . _)
  (if (hash-ref named-buffers name #f)
      (let loop ([i 2])
        (define n (format "~a<~a>" name i))
        (if (hash-ref named-buffers n #f) (loop (add1 i)) n))
      name))
(defprim (generate-new-buffer name . _)
  (funcall 'get-buffer-create (funcall 'generate-new-buffer-name name)))
(defprim (buffer-name [b '()])
  (define buf (find-buffer b))
  (if (and buf (live? buf)) (name-of buf) '()))
(defprim (rename-buffer name . _)
  (define b (api:current-buffer-backend))
  (define old (hash-ref buffer-names b #f))
  (when old (hash-remove! named-buffers old))
  (hash-set! named-buffers name b)
  (hash-set! buffer-names b name)
  name)
(defprim (buffer-list . _) (filter live? (hash-values named-buffers)))
(defprim (set-buffer x)
  (define b (buffer-or-error x))
  (swap-to-current!)
  (api:current-buffer-backend b)
  (swap-in! b)
  b)
(define (kill! b)
  (define name (hash-ref buffer-names b #f))
  (when name (hash-remove! named-buffers name))
  (hash-set! killed-buffers b #t))
;; Only buffers made from Elisp can be killed from Elisp; the core's buffers are killed with
;; `edom-kill-buffer`.
(defprim (kill-buffer [x '()])
  (define b (find-buffer x))
  (cond [(and b (hash-ref buffer-names b #f)) (kill! b) 't]
        [(and b (temp-buffer? b)) (kill! b) 't]
        [else '()]))
(defprim (kill-this-buffer) (funcall 'kill-buffer '()))
(defprim (kill-current-buffer) (funcall 'kill-buffer '()))
;; ---------------------------------------------------------------------------------------------
;; Buffer-local variables (manual, "Buffer-Local Variables"), by swapping: a symbol's cell
;; holds the value for the buffer that is swapped in; the other buffers' values and the
;; default wait in tables. Switching buffers through elisp-lite (`set-buffer`,
;; `with-current-buffer`, `with-temp-buffer`, the end of `save-current-buffer`) and the start
;; of every command swap. A `let` of a buffer-local variable around a buffer switch is not
;; supported.

(define auto-local (make-hasheq))          ; symbol -> #t: local in every buffer once set
(define managed (make-hasheq))             ; symbol -> #t: local somewhere
(define defaults (make-hasheq))            ; symbol -> default value
(define locals (make-weak-hasheq))         ; backend -> (hasheq symbol -> value)
(define swapped-in #f)                     ; the backend whose values the cells hold

(define (locals-of b)
  (or (hash-ref locals b #f) (let ([h (make-hasheq)]) (hash-set! locals b h) h)))

(define (swap-in! b)
  (unless (eq? b swapped-in)
    (define old (and swapped-in (locals-of swapped-in)))
    (define new (and b (locals-of b)))
    (for ([s (in-list (hash-keys managed))])
      (define c (sym-cell s))
      (define v (cell-value c))
      (if (and old (or (hash-has-key? old s) (auto-set? s v)))
          (hash-set! old s v)
          (hash-set! defaults s v))
      (set-cell-value! c (if (and new (hash-has-key? new s))
                             (hash-ref new s)
                             (hash-ref defaults s unbound))))
    (set! swapped-in b)))

(define (swap-to-current!) (swap-in! (api:current-buffer-backend)))

;; A variable made local when set (`make-variable-buffer-local') that the swapped-in buffer
;; has set: its cell holds something other than the default. (Setting it to the default
;; itself is not told apart.)
(define (auto-set? s v)
  (and (hash-ref auto-local s #f) (not (eq? v (hash-ref defaults s unbound)))))
(define (auto-set-here? s b)
  (and b (eq? b swapped-in) (auto-set? s (cell-value (sym-cell s)))))
(set-box! buffer-switch-hook swap-to-current!)

(define (manage! s)
  (swap-to-current!)
  (unless (hash-ref managed s #f)
    (hash-set! managed s #t)
    (hash-set! defaults s (cell-value (sym-cell s)))))

(define (local-here? s)
  (define b (api:current-buffer-backend))
  (and b (hash-ref managed s #f) (or (hash-has-key? (locals-of b) s) (auto-set-here? s b))))

(defprim (make-variable-buffer-local s)
  (manage! s)
  (hash-set! auto-local s #t)
  s)
(defprim (make-local-variable s)
  (manage! s)
  (define b (api:current-buffer-backend))
  (when b (hash-set! (locals-of b) s (cell-value (sym-cell s))))
  s)
(defprim (kill-local-variable s)
  (when (hash-ref managed s #f)
    (swap-to-current!)
    (define b (api:current-buffer-backend))
    (when b (hash-remove! (locals-of b) s))
    (set-cell-value! (sym-cell s) (hash-ref defaults s unbound)))
  s)
(defprim (local-variable-p s [buf '()])
  (swap-to-current!)
  (define b (or (find-buffer buf) (api:current-buffer-backend)))
  (bool (and b (hash-ref managed s #f) (or (hash-has-key? (locals-of b) s) (auto-set-here? s b)))))
(defprim (local-variable-if-set-p s . _)
  (bool (or (hash-ref auto-local s #f) (truthy? (funcall 'local-variable-p s)))))
(defprim (buffer-local-value s buf)
  (swap-to-current!)
  (define b (buffer-or-error buf))
  (cond [(eq? b swapped-in) (el-symbol-value s)]
        [(and (hash-ref managed s #f) (hash-has-key? (locals-of b) s)) (hash-ref (locals-of b) s)]
        [(hash-ref managed s #f) (hash-ref defaults s)]
        [else (el-symbol-value s)]))
(defprim (default-value s)
  (swap-to-current!)
  (if (and (hash-ref managed s #f) (local-here? s))
      (hash-ref defaults s)
      (el-symbol-value s)))
(defprim (set-default s v)
  (swap-to-current!)
  (cond [(and (hash-ref managed s #f) (local-here? s))
         ;; As `set` would check it (SEC-0092, SEC-0105).
         (check-owner-write! (sym-cell s) v)
         (hash-set! defaults s v)]
        [else (el-set s v)
              (when (hash-ref managed s #f) (hash-set! defaults s v))])
  v)
(defprim (default-boundp s)
  (bool (not (eq? (if (hash-ref managed s #f) (hash-ref defaults s unbound)
                      (cell-value (sym-cell s)))
                  unbound))))

;; The local values of the current buffer go, except those of variables whose
;; `permanent-local' property is non-nil (all go with KILL-PERMANENT). The rest of
;; `kill-all-local-variables' is lib/modes.el.
(defprim (edom--kill-local-variables [kill-permanent '()])
  (swap-to-current!)
  (define b (api:current-buffer-backend))
  (when b
    (define h (locals-of b))
    (for ([s (in-list (hash-keys managed))]
          #:when (local-here? s)
          #:unless (and (not (truthy? kill-permanent)) (truthy? (el-get s 'permanent-local))))
      (hash-remove! h s)
      (set-cell-value! (sym-cell s) (hash-ref defaults s unbound))))
  '())

;; Emacs always has a current buffer. When nothing has made one current (Elisp run outside a
;; command: loading a library, a test), it is "*scratch*", an in-memory buffer of elisp-lite.
(define (call-with-some-current-buffer thunk)
  (if (api:current-buffer-backend)
      (thunk)
      (parameterize ([api:current-buffer-backend (funcall 'get-buffer-create "*scratch*")])
        (thunk))))

;; Run THUNK with B current, its buffer-local values swapped in; swap back after.
(define (call-in-buffer b thunk)
  (define outer (api:current-buffer-backend))
  (dynamic-wind
   (lambda () (swap-to-current!))
   (lambda ()
     (parameterize ([api:current-buffer-backend b])
       (dynamic-wind
        (lambda () (swap-in! b))
        (lambda () (funcall thunk))
        (lambda () (swap-in! outer)))))
   void))

(defprim (edom--with-buffer buf thunk) (call-in-buffer (buffer-or-error buf) thunk))
(defprim (edom--with-temp-buffer thunk)
  (define b (make-temp-buffer))
  (begin0 (call-in-buffer b thunk) (kill! b)))
(defprim (edom--save-current-buffer thunk)
  (define outer (api:current-buffer-backend))
  (swap-to-current!)
  (dynamic-wind
   void
   (lambda () (parameterize ([api:current-buffer-backend outer]) (funcall thunk)))
   (lambda () (swap-in! outer))))

;; ---------------------------------------------------------------------------------------------
;; Markers

(define (new-marker) (el-marker #f 0 #f))
(define (check-marker m) (if (el-marker? m) m (wrong-type 'markerp m)))

;; Point marker M at Elisp position P (clamped to the buffer) of buffer B, or nowhere.
(define (set-marker-at! m p b)
  (cond
    [(null? p) (marker-set! m #f 0)]
    [else
     (define buf (or (find-buffer b) (api:current-buffer-backend)))
     (define position (pos p))
     (parameterize ([api:current-buffer-backend buf])
       (marker-set! m buf (sub1 (max 1 (min position (pmax))))))])
  m)

(defprim (markerp x) (bool (el-marker? x)))
(defprim (make-marker) (new-marker))
(defprim (point-marker) (set-marker-at! (new-marker) (pt) '()))
(defprim (point-min-marker) (set-marker-at! (new-marker) 1 '()))
(defprim (point-max-marker) (set-marker-at! (new-marker) (pmax) '()))
(defprim (copy-marker [p '()] [type '()])
  (define m (new-marker))
  (set-el-marker-type! m (truthy? type))
  (cond [(el-marker? p)
         (if (el-marker-buffer p)
             (marker-set! m (el-marker-buffer p) (el-marker-offset p))
             m)
         m]
        [(null? p) m]
        [else (set-marker-at! m p '())]))
(defprim (set-marker m p [b '()]) (set-marker-at! (check-marker m) p b))
(defprim (move-marker m p [b '()]) (set-marker-at! (check-marker m) p b))
(defprim (marker-position m)
  (check-marker m)
  (if (el-marker-buffer m) (add1 (el-marker-offset m)) '()))
(defprim (marker-buffer m) (or (el-marker-buffer (check-marker m)) '()))
(defprim (marker-insertion-type m) (bool (el-marker-type (check-marker m))))
(defprim (set-marker-insertion-type m type)
  (set-el-marker-type! (check-marker m) (truthy? type))
  type)

;; ---------------------------------------------------------------------------------------------
;; The mark and the region. Each buffer has its own mark, and `mark-active` is
;; buffer-local (made so below), as in Emacs.

(defvar! 'mark-active '())
(defvar! 'transient-mark-mode 't)
(defvar! 'mark-even-if-inactive 't)
(defvar! 'mark-ring '())
(defvar! 'mark-ring-max 16)
(defvar! 'deactivate-mark '())
(defvar! 'use-empty-active-region '())

(void (funcall 'make-variable-buffer-local 'mark-active))
(void (funcall 'make-variable-buffer-local 'mark-ring))

(define marks (make-weak-hasheq))   ; backend -> marker

(define (mark-marker)
  (swap-to-current!)
  (define b (api:current-buffer-backend))
  (or (hash-ref marks b #f)
      (let ([m (new-marker)]) (hash-set! marks b m) m)))

(define (mark-offset) (let ([m (mark-marker)]) (and (el-marker-buffer m) (el-marker-offset m))))

(define (active?) (swap-to-current!) (and (truthy? (el-symbol-value 'transient-mark-mode))
                       (truthy? (el-symbol-value 'mark-active))))

(defprim (mark-marker) (mark-marker))
(defprim (mark [force '()])
  (define off (mark-offset))
  (cond [(and (not (truthy? force)) (truthy? (el-symbol-value 'transient-mark-mode))
              (not (truthy? (el-symbol-value 'mark-active)))
              (not (truthy? (el-symbol-value 'mark-even-if-inactive))))
         (signal 'mark-inactive '())]
        [off (add1 off)]
        [else '()]))
(defprim (set-mark p)
  (cond [(null? p) (el-set 'mark-active '()) (set-marker-at! (mark-marker) '() '())]
        [else (set-marker-at! (mark-marker) p '()) (el-set 'mark-active 't)])
  p)
(defprim (push-mark [location '()] [_nomsg '()] [activate '()])
  (define old (mark-offset))
  (when old
    (define ring (cons (set-marker-at! (new-marker) (add1 old) '()) (el-symbol-value 'mark-ring)))
    (el-set 'mark-ring (take ring (min (length ring) (el-symbol-value 'mark-ring-max)))))
  (set-marker-at! (mark-marker) (if (null? location) (pt) location) '())
  (when (or (truthy? activate) (not (truthy? (el-symbol-value 'transient-mark-mode))))
    (el-set 'mark-active 't))
  '())
(defprim (pop-mark)
  (define ring (el-symbol-value 'mark-ring))
  (when (pair? ring)
    (set-marker-at! (mark-marker) (marker-position-of (car ring)) '())
    (el-set 'mark-ring (append (cdr ring) (list (car ring)))))
  '())
(defprim (set-mark-command [arg '()])
  (funcall 'push-mark (pt) '() 't)
  '())
(defprim (activate-mark . _) (swap-to-current!) (when (mark-offset) (el-set 'mark-active 't)) '())
(defprim (deactivate-mark . _) (swap-to-current!) (el-set 'mark-active '()) '())
(defprim (region-active-p) (bool (and (active?) (mark-offset))))
(defprim (use-region-p)
  (bool (and (active?) (mark-offset)
             (or (truthy? (el-symbol-value 'use-empty-active-region))
                 (not (= (mark-offset) (sub1 (pt))))))))
(define (region-bound pick)
  (define off (mark-offset))
  (unless off (signal 'error (list "The mark is not set now, so there is no region")))
  (add1 (pick off (sub1 (pt)))))
(defprim (region-beginning) (region-bound min))
(defprim (region-end) (region-bound max))
(defprim (exchange-point-and-mark . _)
  (define off (mark-offset))
  (unless off (signal 'error (list "No mark set in this buffer")))
  (define here (pt))
  (set-marker-at! (mark-marker) here '())
  (api:buffer-set-point! off)
  '())
(defprim (transient-mark-mode [arg '()])
  (el-set 'transient-mark-mode (if (and (exact-integer? arg) (<= arg 0)) '() 't))
  '())
(defprim (beginning-of-buffer . _)
  (unless (active?) (funcall 'push-mark))
  (api:buffer-set-point! 0)
  '())
(defprim (end-of-buffer . _)
  (unless (active?) (funcall 'push-mark))
  (api:buffer-set-point! (api:buffer-point-max))
  '())

;; ---------------------------------------------------------------------------------------------
;; The kill ring

(defvar! 'kill-ring '())
(defvar! 'kill-ring-max 120)
(defvar! 'kill-ring-yank-pointer '())
(defvar! 'kill-whole-line '())
(defvar! 'last-command '())
(defvar! 'this-command '())

(define (ring) (list-copy* (el-symbol-value 'kill-ring)))

(defprim (kill-new string [replace '()])
  (define r (ring))
  (define new (if (and (truthy? replace) (pair? r)) (cons string (cdr r)) (cons string r)))
  (define kept (take new (min (length new) (el-symbol-value 'kill-ring-max))))
  (el-set 'kill-ring kept)
  (el-set 'kill-ring-yank-pointer kept)
  '())
(defprim (kill-append string before-p)
  (define r (ring))
  (define cur (if (pair? r) (car r) ""))
  (funcall 'kill-new (if (truthy? before-p) (string-append string cur) (string-append cur string))
           (bool (pair? r)))
  '())
(defprim (current-kill n [do-not-move '()])
  (define r (ring))
  (when (null? r) (signal 'error (list "Kill ring is empty")))
  (define yp (list-copy* (el-symbol-value 'kill-ring-yank-pointer)))
  (define at (- (length r) (length (if (null? yp) r yp))))
  (define i (modulo (+ at n) (length r)))
  (unless (truthy? do-not-move) (el-set 'kill-ring-yank-pointer (list-tail r i)))
  (list-ref r i))

(define (kill-range! start end)
  (define s (substring-with-props start end))
  (delete-range! start end)
  (if (eq? (el-symbol-value 'last-command) 'kill-region)
      (funcall 'kill-append s '())
      (funcall 'kill-new s))
  (el-set 'this-command 'kill-region))

(defprim (kill-region beg end . _)
  (define-values (start stop) (region beg end))
  (kill-range! start stop)
  '())
(defprim (copy-region-as-kill beg end . _)
  (define-values (start stop) (region beg end))
  (funcall 'kill-new (substring-with-props start stop))
  (el-set 'mark-active '())
  '())
(defprim (kill-ring-save beg end . _) (funcall 'copy-region-as-kill beg end))
(defprim (kill-line [arg '()])
  (define here (sub1 (pt)))
  (define end
    (cond [(null? arg)
           (define eol (line-end here))
           (if (or (< here eol) (= eol (api:buffer-point-max)))
               (if (and (= here eol) (truthy? (el-symbol-value 'kill-whole-line))) (min (add1 eol) (api:buffer-point-max)) eol)
               (add1 eol))]
          [else (let-values ([(off _left) (move-lines here (if (exact-integer? arg) arg 1))]) off)]))
  (when (= here end) (signal 'end-of-buffer '()))
  (kill-range! (min here end) (max here end))
  '())
(defprim (kill-whole-line [arg '()])
  (define n (if (null? arg) 1 arg))
  (define here (sub1 (pt)))
  (define start (line-start here))
  (define end
    (cond [(> n 0) (let-values ([(off left) (move-lines start n)])
                     (if (and (> left 0) (= off (api:buffer-point-max))) off off))]
          [else (line-end here)]))
  (define start* (if (and (<= n 0) (> start 0)) (sub1 start) start))
  (kill-range! start* end)
  '())
(defprim (kill-word n)
  (define here (sub1 (pt)))
  (define end (for/fold ([off here]) ([_ (in-range (abs n))])
                (if (> n 0) (forward-word-offset off) (backward-word-offset off))))
  (kill-range! (min here end) (max here end))
  '())
(defprim (backward-kill-word n) (funcall 'kill-word (- n)))
(defprim (insert-for-yank string)
  (define at (sub1 (pt)))
  (insert-at! at string)
  (api:buffer-set-point! (+ at (string-length string)))
  '())
(defprim (yank [arg '()])
  (define n (cond [(null? arg) 0] [(exact-integer? arg) (sub1 arg)] [else 0]))
  (funcall 'push-mark)
  (funcall 'insert-for-yank (funcall 'current-kill n))
  (when (pair? arg) (funcall 'exchange-point-and-mark))
  (el-set 'this-command 'yank)
  '())

;; ---------------------------------------------------------------------------------------------
;; Columns: a tab advances to the next multiple of `tab-width`.

(defvar! 'tab-width 8)
(defvar! 'indent-tabs-mode '())

(define (column-at start off)
  (define tw (el-symbol-value 'tab-width))
  (for/fold ([col 0]) ([c (in-string (api:buffer-substring start off))])
    (if (char=? c #\tab) (* tw (add1 (quotient col tw))) (add1 col))))

(defprim (current-column)
  (define off (sub1 (pt)))
  (column-at (line-start off) off))
(defprim (move-to-column column [force '()])
  (define here (sub1 (pt)))
  (define start (line-start here))
  (define end (line-end here))
  (define tw (el-symbol-value 'tab-width))
  (define text (api:buffer-substring start end))
  (let loop ([i 0] [col 0])
    (cond
      [(or (>= col column) (= i (string-length text)))
       (api:buffer-set-point! (+ start i))
       (when (and (< col column) (eq? force 't))
         (insert-at! (+ start i) (make-string (- column col) #\space))
         (api:buffer-set-point! (+ start i (- column col))))
       (if (and (< col column) (eq? force 't)) column col)]
      [else
       (define c (string-ref text i))
       (loop (add1 i) (if (char=? c #\tab) (* tw (add1 (quotient col tw))) (add1 col)))])))
(defprim (line-move-visual . _) '())

;; ---------------------------------------------------------------------------------------------
;; Transposition (manual, "Transposition"; the command `transpose-lines`): the line before
;; point's line is moved past ARG lines; point ends after it.

(defprim (transpose-lines arg)
  (define n (if (exact-integer? arg) arg 1))
  (when (zero? n) (signal 'edom-unsupported (list 'transpose-lines "an argument of 0 (exchanging the lines at point and mark)")))
  (define here (sub1 (pt)))
  (define cur (line-start here))
  (when (= cur 0) (signal 'error (list "Don't have two things to transpose")))
  ;; The line moved, with its newline.
  (define prev (line-start (sub1 cur)))
  (define text (api:buffer-substring prev cur))
  (delete-range! prev cur)
  ;; Count lines from where the moved line was; a last line without a newline gets one.
  (define-values (target left) (move-lines prev (if (> n 0) n (- n 1))))
  (define size (api:buffer-point-max))
  (define at
    (cond [(and (> n 0) (> left 0) (= target size))
           (cond [(and (> size 0) (not (eqv? (char-at (sub1 size)) #\newline)))
                  (insert-at! size "\n")
                  (add1 size)]
                 [else size])]
          [(> n 0) target]
          [else target]))
  (insert-at! at text)
  (api:buffer-set-point! (+ at (string-length text)))
  '())

;; ---------------------------------------------------------------------------------------------
;; Syntax tables (regexp.rkt holds the table and what uses it). Only the class of each entry
;; matters; flags, matching parentheses and comment syntax are accepted and ignored.

(define (check-table t) (if (syntax-table? t) t (wrong-type 'syntax-table-p t)))
(defprim (syntax-table-p x) (bool (syntax-table? x)))
(defprim (standard-syntax-table) standard-syntax-table)
;; The current table of each buffer, and of no buffer.
(define buffer-syntax-tables (make-weak-hasheq))
(define no-buffer-syntax-table (box standard-syntax-table))
(set-box! syntax-table-getter
          (lambda ()
            (define b (api:current-buffer-backend))
            (if b (hash-ref buffer-syntax-tables b standard-syntax-table) (unbox no-buffer-syntax-table))))
(define (set-current-table! t)
  (define b (api:current-buffer-backend))
  (if b (hash-set! buffer-syntax-tables b t) (set-box! no-buffer-syntax-table t)))
(defprim (syntax-table) (current-table))
(defprim (set-syntax-table t) (set-current-table! (check-table t)) t)
(defprim (make-syntax-table [parent '()])
  (syntax-table (make-hasheqv) (if (null? parent) standard-syntax-table (check-table parent))))
(defprim (copy-syntax-table [t '()])
  (define src (if (null? t) standard-syntax-table (check-table t)))
  (syntax-table (hash-copy (syntax-table-entries src))
                (or (syntax-table-parent src) (and (not (eq? src standard-syntax-table))
                                                   standard-syntax-table))))
(defprim (syntax-table-parent t) (or (syntax-table-parent (check-table t)) '()))
(defprim (set-syntax-table-parent t parent)
  (set-syntax-table-parent! (check-table t) (if (null? parent) #f (check-table parent)))
  parent)
(defprim (modify-syntax-entry c entry [t '()])
  (unless (and (string? entry) (> (string-length entry) 0)) (wrong-type 'stringp entry))
  (define table (if (null? t) (current-table) (check-table t)))
  (define k (let ([k (string-ref entry 0)]) (if (char=? k #\-) #\space k)))
  (define-values (lo hi)
    (if (pair? c) (values (car c) (cdr c)) (values c c)))
  (for ([i (in-range lo (add1 hi))])
    (hash-set! (syntax-table-entries table) (integer->char i) k))
  '())
(defprim (edom--with-syntax-table t thunk)
  (define b (api:current-buffer-backend))
  (define saved (current-table))
  (dynamic-wind
   (lambda () (set-current-table! (check-table t)))
   (lambda () (funcall thunk))
   (lambda () (parameterize ([api:current-buffer-backend b]) (set-current-table! saved)))))
;; Syntax tables are the char-tables elisp-lite has, as far as their parents go.
(defprim (char-table-parent t) (funcall 'syntax-table-parent t))
(defprim (set-char-table-parent t parent) (funcall 'set-syntax-table-parent t parent))
