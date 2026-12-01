#lang racket/base
;; Primitives: buffers and key bindings, on top of lisp/runtime/api.rkt.
;;
;; Elisp positions are 1-based; api.rkt positions are 0-based. Every primitive here converts at
;; its boundary and nothing else in elisp-lite talks to api.rkt's buffer functions.

(require racket/list
         racket/string
         "core.rkt"
         "print.rkt"
         "regexp.rkt"
         "strings.rkt"
         "lists.rkt"
         (prefix-in api: "../runtime/api.rkt"))

(provide (protect-out make-temp-buffer key->protocol parse-key-description
         ;; For editing.rkt.
         pos offset pt pmax char-at line-start line-end move-lines region
         insert-at! delete-range! substring-with-props marker-set! current-tbuf
         forward-word-offset backward-word-offset temp-buffer?))

;; ---------------------------------------------------------------------------------------------
;; The core's commands, buffers and elements (protocol version 3)
;;
;; These have no counterpart in the Emacs Lisp manual with the same meaning (a buffer here
;; is an id of the core, not an Elisp buffer object), so they carry the `edom-` prefix
;; instead of borrowing a documented name. They need a command that runs against a core.

(define (command-name-string who name)
  (cond [(string? name) name]
        [(and (symbol? name) (not (null? name))) (symbol->string name)]
        [else (wrong-type 'commandp name)]))

;; An argument for a command of the core: an integer, a string, t (true), nil (the empty
;; list) or a list of these.
(define (wire-argument v)
  (cond [(eq? v 't) #t]
        [(or (exact-integer? v) (null? v)) v]
        [(string? v) (string->immutable-string v)]
        [(pair? v) (map wire-argument v)]
        [else (wrong-type 'edom-command-argument-p v)]))

;; (edom-run-command COMMAND &rest ARGS): run a command of the core, or of any Lisp front
;; end, by name (a symbol or a string) through the core. Returns the command's value
;; (protocol 26, decision 0184): `t` for true, nil for false or none.
(defprim (edom-run-command name . args)
  (wire->elisp (apply api:run-command (command-name-string 'edom-run-command name)
                      (map wire-argument args))))

;; Advice on a name of the export registry (decision 0185): `advice-add` on a symbol whose
;; function cell is empty here, while a core is connected, goes to the core, which keeps it
;; with every language's advice and runs it around the command or function of that name,
;; wherever it lives. Each returns nil when it does not apply (no core, or a function of
;; Elisp's own), and the caller keeps the advice in Elisp.
(define registry-advice (make-weak-hash)) ; the Elisp function -> the procedure the core has

(define (registry-name? s)
  (and (symbol? s) (not (null? s)) (symbol-interned? s)
       (null? (cell-function (sym-cell s)))
       (api:current-function-checker)
       #t))

(defprim (edom--registry-advise s how function [props '()])
  (cond
    [(registry-name? s)
     (define proc
       (hash-ref! registry-advice function
                  (lambda ()
                    (define f (resolve-function function))
                    (lambda args (apply f (map wire->elisp args))))))
     (api:advice-add (symbol->string s) how proc (if (list? props) props '()))
     't]
    [else '()]))

(defprim (edom--registry-unadvise s function)
  (define proc (and (registry-name? s) (registry-advice-proc s function)))
  (bool (and proc (api:advice-remove (symbol->string s) proc))))

(defprim (edom--registry-advice-member-p function s)
  (define proc (and (registry-name? s) (registry-advice-proc s function)))
  (bool (and proc (api:advice-member-p proc (symbol->string s)))))

;; The procedure advice `function` was added as, or `function` itself when it is a name the
;; advice was given (PROPS's `name`).
(define (registry-advice-proc s function)
  (or (hash-ref registry-advice function #f)
      (and (or (symbol? function) (string? function)) function)))

;; Hooks of the registry (decision 0186): `add-hook` of a hook the core runs (the core's, a
;; mode's, a package's, the owner's control Lisp's), while a core is connected, also adds the
;; function there, so that it runs when the core runs the hook, wherever that is. A normal
;; hook's function (a name ending in `-hook`) is called with no arguments, as Emacs calls
;; it, with the event's buffer current; an abnormal one's with the hook's arguments.
;; `after-change-functions` is left out: Emacs calls its functions with (BEG END LEN), the
;; core with its transaction. LOCAL hooks stay Elisp's.
(define registry-hook-procs (make-hash)) ; (hook . function) -> the procedure the core has

(define (registry-hook-name? s)
  (and (symbol? s) (not (null? s)) (symbol-interned? s)
       (not (memq s '(after-change-functions timer-event-handler)))
       (api:current-hook-checker)
       (api:registry-hook? (symbol->string s))))

(defprim (edom--registry-add-hook hook function)
  (cond
    [(registry-hook-name? hook)
     (define normal? (regexp-match? #rx"-hook$" (symbol->string hook)))
     (define key (cons hook function))
     (unless (hash-ref registry-hook-procs key #f)
       (define proc
         (procedure-rename
          (lambda args
            (define f (resolve-function function))
            (if normal? (f) (apply f (map wire->elisp args)))
            (void))
          (if (and (symbol? function) (not (null? function))) function 'lambda)))
       (hash-set! registry-hook-procs key proc)
       (api:add-hook (symbol->string hook) proc))
     't]
    [else '()]))

(defprim (edom--registry-remove-hook hook function)
  (define key (cons hook function))
  (define proc (hash-ref registry-hook-procs key #f))
  (when proc
    (hash-remove! registry-hook-procs key)
    (api:remove-hook (symbol->string hook) proc))
  (bool proc))

;; A value from the wire as Elisp has it: `#t` is `t`, `#f` nil.
(define (wire->elisp v)
  (cond
    [(eq? v #t) 't]
    [(eq? v #f) '()]
    [(pair? v) (map wire->elisp v)]
    [else v]))

;; (edom-create-buffer NAME &optional TEXT SHOW): make a buffer of the core that visits no
;; file and return its id.
(defprim (edom-create-buffer name [text ""] [show '()])
  (unless (string? name) (wrong-type 'stringp name))
  (unless (string? text) (wrong-type 'stringp text))
  (api:create-buffer (string->immutable-string name) (string->immutable-string text)
                     #:show? (not (null? show))))

;; (edom-buffer-list): an alist of (ID . NAME) for the core's buffers.
(defprim (edom-buffer-list) (api:buffer-list))

(define (buffer-designator v)
  (cond [(exact-nonnegative-integer? v) v]
        [(string? v) (string->immutable-string v)]
        [else (wrong-type 'edom-buffer-designator-p v)]))

;; BUFFER is an id or a name.
(defprim (edom-switch-to-buffer buffer) (api:switch-to-buffer (buffer-designator buffer)) '())
(defprim (edom-kill-buffer buffer) (api:kill-buffer (buffer-designator buffer)) '())

;; (edom-elements-by-role ROLE &rest ATTRIBUTES), (edom-elements-by-tag TAG &rest
;; ATTRIBUTES): the elements of the current buffer's document with that role, or local
;; name, in document order. Each is (ID TAG ROLE START . ALIST): START is the position of
;; the element's text in the buffer (1-based) or nil, ALIST holds those of ATTRIBUTES the
;; element has.
(define (element-list found)
  (for/list ([e (in-list found)])
    (list* (api:element-info-id e)
           (api:element-info-tag e)
           (or (api:element-info-role e) '())
           (let ([start (api:element-info-start e)]) (if start (add1 start) '()))
           (api:element-info-attributes e))))
(define (name-string v)
  (cond [(string? v) (string->immutable-string v)]
        [(and (symbol? v) (not (null? v))) (symbol->string v)]
        [else (wrong-type 'stringp v)]))
(defprim (edom-elements-by-role role . attributes)
  (element-list (api:elements-by-role (name-string role) #:attributes (map name-string attributes))))
(defprim (edom-elements-by-tag tag . attributes)
  (element-list (api:elements-by-tag (name-string tag) #:attributes (map name-string attributes))))

;; ---------------------------------------------------------------------------------------------
;; Temporary buffers: in-memory backends that also keep text properties.

(struct tbuf ([text #:mutable] [point #:mutable] [runs #:mutable]))
(define temp-buffers (make-weak-hasheq))   ; backend -> tbuf

(define (make-temp-buffer [initial ""])
  (define t (tbuf initial (string-length initial) '()))
  (define (check who pos)
    (unless (<= 0 pos (string-length (tbuf-text t)))
      (args-out-of-range pos)))
  (define b
    (api:buffer-backend
     (lambda (pos str)
       (check 'insert pos)
       (define text (tbuf-text t))
       (define n (string-length str))
       (set-tbuf-text! t (string-append (substring text 0 pos) str (substring text pos)))
       (set-tbuf-runs! t (append (props-slice (tbuf-runs t) 0 pos 0)
                                 (shift-props (props-slice (tbuf-runs t) pos (string-length text) 0)
                                              (+ pos n))))
       (when (<= pos (tbuf-point t)) (set-tbuf-point! t (+ (tbuf-point t) n)))
       (void))
     (lambda (start end)
       (check 'delete end)
       (define text (tbuf-text t))
       (set-tbuf-text! t (string-append (substring text 0 start) (substring text end)))
       (set-tbuf-runs! t (normalize-props
                          (append (props-slice (tbuf-runs t) 0 start 0)
                                  (shift-props (props-slice (tbuf-runs t) end (string-length text) 0)
                                               start))))
       (define p (tbuf-point t))
       (cond [(>= p end) (set-tbuf-point! t (- p (- end start)))]
             [(> p start) (set-tbuf-point! t start)])
       (void))
     (lambda (start end) (check 'substring end) (substring (tbuf-text t) start end))
     (lambda () (tbuf-point t))
     (lambda (pos) (check 'set-point pos) (set-tbuf-point! t pos) (void))
     (lambda () (string-length (tbuf-text t)))
     (lambda (pos)
       (check 'char-after pos)
       (and (< pos (string-length (tbuf-text t))) (string-ref (tbuf-text t) pos)))))
  (hash-set! temp-buffers b t)
  b)

(define (current-tbuf) (hash-ref temp-buffers (api:current-buffer-backend) #f))
(define (temp-buffer? b) (and (hash-ref temp-buffers b #f) #t))

;; ---------------------------------------------------------------------------------------------
;; Position helpers

(define (pmax) (add1 (api:buffer-point-max)))
(define (pt) (add1 (api:buffer-point)))

(define (pos x)
  (cond [(exact-integer? x) x]
        [(el-marker? x) (marker-position-of x)]
        [else (wrong-type 'integer-or-marker-p x)]))

;; Check that an Elisp position is inside the buffer and return the 0-based offset.
(define (offset x)
  (define p (pos x))
  (unless (<= 1 p (pmax)) (args-out-of-range p))
  (sub1 p))

(define (whole-text) (api:buffer-substring 0 (api:buffer-point-max)))

;; Markers that follow edits (core.rkt `el-marker`), per buffer backend; weak, so a marker
;; nothing refers to any more is dropped. save-excursion's saved point is one of them.
(define buffer-markers (make-weak-hasheq))   ; backend -> (weak hasheq marker -> #t)

(define (register-marker! m)
  (define b (el-marker-buffer m))
  (when b
    (define ms (or (hash-ref buffer-markers b #f)
                   (let ([h (make-weak-hasheq)]) (hash-set! buffer-markers b h) h)))
    (hash-set! ms m #t)))
(define (unregister-marker! m)
  (define b (el-marker-buffer m))
  (define ms (and b (hash-ref buffer-markers b #f)))
  (when ms (hash-remove! ms m)))

;; Point marker M at 0-based OFFSET of backend B (or nowhere when B is #f).
(define (marker-set! m b off)
  (unregister-marker! m)
  (set-el-marker-buffer! m b)
  (set-el-marker-offset! m off)
  (register-marker! m))

(define (current-markers)
  (define ms (hash-ref buffer-markers (api:current-buffer-backend) #f))
  (if ms (hash-keys ms) '()))

(define (adjust-markers-insert! at n)
  (for ([m (in-list (current-markers))])
    (define p (el-marker-offset m))
    (when (or (> p at) (and (= p at) (el-marker-type m)))
      (set-el-marker-offset! m (+ p n)))))
(define (adjust-markers-delete! start end)
  (for ([m (in-list (current-markers))])
    (define p (el-marker-offset m))
    (cond [(>= p end) (set-el-marker-offset! m (- p (- end start)))]
          [(> p start) (set-el-marker-offset! m start)])))

;; Modification state (manual, "Buffer Modification", "Change Hooks"): per buffer, a tick
;; that every edit advances (`buffer-modified-tick', `buffer-chars-modified-tick') and the
;; tick of the last time it was marked unmodified (#f: marked modified). Elisp's edits run
;; `before-change-functions' and `after-change-functions'; the core's edits (typing in
;; edom) do not reach them yet (C-23).
(struct ticks ([tick #:mutable] [saved #:mutable]))
(define buffer-ticks (make-weak-hasheq))
(define (ticks-of b)
  (or (hash-ref buffer-ticks b #f) (let ([t (ticks 1 1)]) (hash-set! buffer-ticks b t) t)))
(define (modified? b)
  (define t (ticks-of b))
  (or (not (ticks-saved t)) (> (ticks-tick t) (ticks-saved t))))

(define (check-writable!)
  (when (and (truthy? (cell-value (sym-cell 'buffer-read-only)))
             (not (truthy? (cell-value (sym-cell 'inhibit-read-only)))))
    (signal 'buffer-read-only (list (or (api:current-buffer-backend) '())))))

(define (run-change-hook! hook . args)
  (define v (cell-value (sym-cell hook)))
  (unless (or (eq? v unbound) (null? v)
              (truthy? (cell-value (sym-cell 'inhibit-modification-hooks))))
    (with-dynamic ([(sym-cell 'inhibit-modification-hooks) 't])
      (apply funcall 'run-hook-with-args hook args))))

(define (before-change! start end)
  (check-writable!)
  (define b (api:current-buffer-backend))
  (when (and b (not (modified? b))) (run-change-hook! 'first-change-hook))
  (run-change-hook! 'before-change-functions (add1 start) (add1 end)))

(define (after-change! start end old-length)
  (define b (api:current-buffer-backend))
  (when b
    (define t (ticks-of b))
    (set-ticks-tick! t (add1 (ticks-tick t))))
  (run-change-hook! 'after-change-functions (add1 start) (add1 end) old-length))

(define (insert-at! at text)
  (unless (string=? text "")
    (before-change! at at)
    (forget-window!)
    (api:buffer-insert! at text)
    (adjust-markers-insert! at (string-length text))
    (define t (current-tbuf))
    (define ps (string-props text))
    (when (and t (pair? ps))
      (set-tbuf-runs! t (normalize-props (append (tbuf-runs t) (shift-props ps at)))))
    (after-change! at (+ at (string-length text)) 0)))

(define (delete-range! start end)
  (when (< start end)
    (before-change! start end)
    (forget-window!)
    (api:buffer-delete! start end)
    (adjust-markers-delete! start end)
    (after-change! start start (- end start))))

(define (mark-if-unibyte s)
  (when (hash-ref unibyte-buffers (api:current-buffer-backend) #f) (hash-set! unibyte-strings s #t))
  s)

(define (substring-with-props start end)
  (define s (mark-if-unibyte (string-copy (api:buffer-substring start end))))
  (define t (current-tbuf))
  (when (and t (pair? (tbuf-runs t)))
    (set-string-props! s (props-slice (tbuf-runs t) start end)))
  s)

;; ---------------------------------------------------------------------------------------------
;; Point and motion

(defprim (point) (pt))
(defprim (point-min) 1)
(defprim (point-max) (pmax))
(defprim (buffer-size . _) (api:buffer-point-max))
(defprim (goto-char p)
  (api:buffer-set-point! (sub1 (max 1 (min (pos p) (pmax)))))
  p)

(define (move-by! n)
  (define target (+ (pt) n))
  (cond [(< target 1) (api:buffer-set-point! 0) (signal 'beginning-of-buffer '())]
        [(> target (pmax)) (api:buffer-set-point! (sub1 (pmax))) (signal 'end-of-buffer '())]
        [else (api:buffer-set-point! (sub1 target))])
  '())
(defprim (forward-char [n '()]) (move-by! (if (null? n) 1 n)))
(defprim (backward-char [n '()]) (move-by! (- (if (null? n) 1 n))))
(defprim (bobp) (bool (= (pt) 1)))
(defprim (eobp) (bool (= (pt) (pmax))))

;; Characters are read through a window of text around the offset asked for, fetched with
;; one query and kept until elisp-lite edits the buffer (`insert-at!`, `delete-range!`):
;; line and word primitives walk character by character, and against a core each
;; `char-after` would be a round trip. Like the runtime's own tracking of point, this
;; assumes nothing else edits the buffer while a command runs (protocol section 9).
(define text-windows (make-weak-hasheq))   ; backend -> (start . text)
(define window-radius 2048)
(define (forget-window!) (hash-remove! text-windows (api:current-buffer-backend)))
(define (char-at off)
  (define n (api:buffer-point-max))
  (and (<= 0 off) (< off n)
       (let* ([b (api:current-buffer-backend)]
              [w (hash-ref text-windows b #f)])
         (if (and w (<= (car w) off) (< off (+ (car w) (string-length (cdr w)))))
             (string-ref (cdr w) (- off (car w)))
             (let* ([start (max 0 (- off window-radius))]
                    [text (api:buffer-substring start (min n (+ off window-radius)))])
               (hash-set! text-windows b (cons start text))
               (string-ref text (- off start)))))))
(defprim (bolp) (bool (or (= (pt) 1) (eqv? (char-at (- (pt) 2)) #\newline))))
(defprim (eolp) (bool (or (= (pt) (pmax)) (eqv? (char-at (sub1 (pt))) #\newline))))
(define (char-code c) (if c (char->integer c) '()))
(defprim (char-after [p '()])
  (define x (if (null? p) (pt) (pos p)))
  (if (<= 1 x (sub1 (pmax))) (char-code (char-at (sub1 x))) '()))
(defprim (char-before [p '()])
  (define x (if (null? p) (pt) (pos p)))
  (if (<= 2 x (pmax)) (char-code (char-at (- x 2))) '()))
(defprim (following-char) (let ([c (char-at (sub1 (pt)))]) (if c (char->integer c) 0)))
(defprim (preceding-char) (let ([c (char-at (- (pt) 2))]) (if c (char->integer c) 0)))

;; 0-based offset of the start/end of the line containing offset `off`.
(define (line-start off)
  (let loop ([i off]) (if (or (= i 0) (eqv? (char-at (sub1 i)) #\newline)) i (loop (sub1 i)))))
(define (line-end off)
  (define n (api:buffer-point-max))
  (let loop ([i off]) (if (or (= i n) (eqv? (char-at i) #\newline)) i (loop (add1 i)))))

;; Move `n` lines forward (negative: backward) from offset `off`; returns the offset of the
;; start of the target line and how many lines could not be moved.
(define (move-lines off n)
  (define size (api:buffer-point-max))
  (cond
    [(> n 0)
     (let loop ([i off] [n n])
       (cond [(zero? n) (values i 0)]
             [else
              (define e (line-end i))
              (if (= e size) (values e n) (loop (add1 e) (sub1 n)))]))]
    [else
     (let loop ([i (line-start off)] [n n])
       (cond [(zero? n) (values i 0)]
             [(= i 0) (values 0 (- n))]
             [else (loop (line-start (sub1 i)) (add1 n))]))]))

(define (line-pos n start?)
  (define-values (off _) (move-lines (sub1 (pt)) (sub1 (if (null? n) 1 n))))
  (add1 (if start? (line-start off) (line-end off))))
(defprim (line-beginning-position [n '()]) (line-pos n #t))
(defprim (line-end-position [n '()]) (line-pos n #f))
(defprim (pos-bol [n '()]) (line-pos n #t))
(defprim (pos-eol [n '()]) (line-pos n #f))
(defprim (beginning-of-line [n '()]) (api:buffer-set-point! (sub1 (line-pos n #t))) '())
(defprim (end-of-line [n '()]) (api:buffer-set-point! (sub1 (line-pos n #f))) '())
(defprim (forward-line [n '()])
  (define-values (off left) (move-lines (sub1 (pt)) (if (null? n) 1 n)))
  (api:buffer-set-point! off)
  left)
(defprim (current-column) (- (sub1 (pt)) (line-start (sub1 (pt)))))
(defprim (line-number-at-pos [p '()] . _)
  (define off (if (null? p) (sub1 (pt)) (offset p)))
  (add1 (for/sum ([c (in-string (api:buffer-substring 0 off))]) (if (char=? c #\newline) 1 0))))

;; Word motion: a word is a run of letters and digits.
(define (forward-word-offset off)
  (define n (api:buffer-point-max))
  (let* ([i (let skip ([i off]) (if (and (< i n) (not (word-char? (char-at i)))) (skip (add1 i)) i))]
         [i (let word ([i i]) (if (and (< i n) (word-char? (char-at i))) (word (add1 i)) i))])
    i))
(define (backward-word-offset off)
  (let* ([i (let skip ([i off]) (if (and (> i 0) (not (word-char? (char-at (sub1 i))))) (skip (sub1 i)) i))]
         [i (let word ([i i]) (if (and (> i 0) (word-char? (char-at (sub1 i)))) (word (sub1 i)) i))])
    i))
(define (move-words! n)
  (define start (sub1 (pt)))
  (define end
    (for/fold ([off start]) ([_ (in-range (abs n))])
      (if (> n 0) (forward-word-offset off) (backward-word-offset off))))
  (api:buffer-set-point! end)
  ;; t when every requested word was crossed.
  (bool (or (zero? n) (not (= end (if (> n 0) (api:buffer-point-max) 0))) (not (= end start)))))
(defprim (forward-word [n '()]) (move-words! (if (null? n) 1 n)))
(defprim (backward-word [n '()]) (move-words! (- (if (null? n) 1 n))))

(define (skip-chars! spec limit forward?)
  (define rx (compile-emacs-regexp (string-append "[" spec "]") #f))
  (define start (sub1 (pt)))
  (define bound (cond [(null? limit) (if forward? (api:buffer-point-max) 0)]
                      [else (sub1 (max 1 (min limit (pmax))))]))
  (define (in-set? c) (and c (regexp-match? rx (string c))))
  (define end
    (if forward?
        (let loop ([i start]) (if (and (< i bound) (in-set? (char-at i))) (loop (add1 i)) i))
        (let loop ([i start]) (if (and (> i bound) (in-set? (char-at (sub1 i)))) (loop (sub1 i)) i))))
  (api:buffer-set-point! end)
  (- end start))
(defprim (skip-chars-forward spec [limit '()]) (skip-chars! spec limit #t))
(defprim (skip-chars-backward spec [limit '()]) (skip-chars! spec limit #f))

;; ---------------------------------------------------------------------------------------------
;; Text

(define (insert-args! args)
  (for ([a (in-list args)])
    (define text (cond [(string? a) a]
                       [(exact-integer? a) (string (integer->char a))]
                       [else (wrong-type 'char-or-string-p a)]))
    (insert-at! (api:buffer-point) text))
  '())
(defprim (insert . args) (insert-args! args))
(defprim (insert-before-markers . args) (insert-args! args))
(defprim (insert-and-inherit . args) (insert-args! args))
(defprim (insert-char c [count '()] . _)
  (insert-at! (api:buffer-point) (make-string (if (null? count) 1 count) (integer->char c)))
  '())
(defprim (newline [n '()] . _)
  (insert-at! (api:buffer-point) (make-string (if (null? n) 1 n) #\newline))
  '())

(define (region a b)
  (define x (offset a))
  (define y (offset b))
  (values (min x y) (max x y)))

(defprim (delete-region a b)
  (define-values (start end) (region a b))
  (delete-range! start end)
  '())
(defprim (delete-and-extract-region a b)
  (define-values (start end) (region a b))
  (define s (substring-with-props start end))
  (delete-range! start end)
  s)
(defprim (delete-char n . _)
  (define p (sub1 (pt)))
  (define target (+ p n))
  (cond [(< target 0) (signal 'beginning-of-buffer '())]
        [(> target (api:buffer-point-max)) (signal 'end-of-buffer '())]
        [else (delete-range! (min p target) (max p target))])
  '())
(defprim (delete-backward-char n . _)
  (define p (sub1 (pt)))
  (when (< (- p n) 0) (signal 'beginning-of-buffer '()))
  (delete-range! (- p n) p)
  '())
(defprim (erase-buffer) (delete-range! 0 (api:buffer-point-max)) '())
(defprim (buffer-substring a b)
  (define-values (start end) (region a b))
  (substring-with-props start end))
(defprim (buffer-substring-no-properties a b)
  (define-values (start end) (region a b))
  (mark-if-unibyte (string-copy (api:buffer-substring start end))))
(defprim (buffer-string) (substring-with-props 0 (api:buffer-point-max)))

(define (case-region! a b convert)
  (define-values (start end) (region a b))
  (define old (api:buffer-substring start end))
  (define new (convert old))
  (unless (string=? old new)
    (define p (api:buffer-point))
    (delete-range! start end)
    (insert-at! start new)
    (api:buffer-set-point! p))
  '())
(defprim (upcase-region a b . _) (case-region! a b (lambda (s) (funcall 'upcase s))))
(defprim (downcase-region a b . _) (case-region! a b (lambda (s) (funcall 'downcase s))))
(defprim (capitalize-region a b . _) (case-region! a b (lambda (s) (funcall 'capitalize s))))

(define (case-word! n convert)
  (define start (api:buffer-point))
  (define end (for/fold ([off start]) ([_ (in-range (abs n))])
                (if (> n 0) (forward-word-offset off) (backward-word-offset off))))
  (case-region! (add1 start) (add1 end) convert)
  (when (> n 0) (api:buffer-set-point! end))
  '())
(defprim (upcase-word n) (case-word! n (lambda (s) (funcall 'upcase s))))
(defprim (downcase-word n) (case-word! n (lambda (s) (funcall 'downcase s))))
(defprim (capitalize-word n) (case-word! n (lambda (s) (funcall 'capitalize s))))

;; ---------------------------------------------------------------------------------------------
;; Buffers as values

(defprim (current-buffer) (or (api:current-buffer-backend) '()))
(defprim (bufferp x) (bool (api:buffer-backend? x)))
(defprim (buffer-file-name . _) '())
(define (buffer-arg who buf)
  (cond [(null? buf) (or (api:current-buffer-backend) (signal 'error (list "No current buffer")))]
        [(api:buffer-backend? buf) buf]
        [else (or (funcall 'get-buffer buf) (wrong-type 'bufferp buf))]))
(defprim (buffer-modified-p [buf '()]) (bool (modified? (buffer-arg 'buffer-modified-p buf))))
(defprim (set-buffer-modified-p flag)
  (define t (ticks-of (buffer-arg 'set-buffer-modified-p '())))
  (cond [(not (truthy? flag)) (set-ticks-saved! t (ticks-tick t))]
        [(not (modified? (buffer-arg 'set-buffer-modified-p '()))) (set-ticks-saved! t #f)])
  flag)
(defprim (restore-buffer-modified-p flag) (funcall 'set-buffer-modified-p flag))
(defprim (buffer-modified-tick [buf '()]) (ticks-tick (ticks-of (buffer-arg 'buffer-modified-tick buf))))
(defprim (buffer-chars-modified-tick [buf '()])
  (ticks-tick (ticks-of (buffer-arg 'buffer-chars-modified-tick buf))))
(defvar! 'before-change-functions '())
(defvar! 'after-change-functions '())
(defvar! 'first-change-hook '())
(defvar! 'inhibit-modification-hooks '())
(defvar! 'buffer-read-only '())
;; Narrowing is round 2 of C-22: `widen' and `buffer-narrowed-p' are right for a buffer
;; that cannot be narrowed.
(defprim (widen) '())
(defprim (narrow-to-region . _)
  (signal 'edom-unsupported (list 'narrow-to-region "narrowing (C-22 round 2)")))
(defprim (buffer-narrowed-p) '())

(defprim (edom--with-temp-buffer thunk)
  (parameterize ([api:current-buffer-backend (make-temp-buffer)]) (funcall thunk)))
(defprim (edom--save-current-buffer thunk)
  (parameterize ([api:current-buffer-backend (api:current-buffer-backend)]) (funcall thunk)))
(defprim (edom--save-excursion thunk)
  (define b (api:current-buffer-backend))
  (cond
    [(not b) (funcall thunk)]
    [else
     (define m (el-marker #f 0 #f))
     (dynamic-wind
      (lambda () (marker-set! m b (api:buffer-point)))
      (lambda () (funcall thunk))
      (lambda ()
        (define p (el-marker-offset m))
        (unregister-marker! m)
        (parameterize ([api:current-buffer-backend b])
          (api:buffer-set-point! (min p (api:buffer-point-max))))))]))

;; ---------------------------------------------------------------------------------------------
;; Searching. Buffer match data holds 1-based positions.

(set-box! match-string-source
          (lambda (start end) (substring-with-props (sub1 start) (sub1 end))))

(define (search-failed what noerror bound forward?)
  (cond [(null? noerror) (signal 'search-failed (list what))]
        [else
         (unless (eq? noerror 't)
           (api:buffer-set-point! (if (null? bound)
                                      (if forward? (api:buffer-point-max) 0)
                                      (sub1 bound))))
         '()]))

;; Find one regexp match forward from offset `from`, not extending past offset `limit`.
(define (find-forward rx text from limit)
  (regexp-search rx text from limit))

;; Find the match that starts latest at or before `from` and not before `limit`.
(define (find-backward rx text from limit)
  (let loop ([i from])
    (cond [(< i limit) #f]
          [else
           (define m (regexp-search rx text i from))
           (cond [(and m (= (caar m) i)) m]
                 [(not m) (loop (sub1 i))]
                 [else (loop (sub1 i))])])))

(define (search! rx what bound noerror count forward?)
  (define n (if (null? count) 1 count))
  (define text (whole-text))
  (define size (string-length text))
  (define limit (cond [(null? bound) (if forward? size 0)]
                      [else (sub1 (max 1 (min (pos bound) (add1 size))))]))
  (let loop ([from (api:buffer-point)] [k n] [last #f])
    (cond
      [(zero? k)
       (when last
         (match-in-string! last 1)
         (api:buffer-set-point! (if forward? (cdar last) (caar last))))
       (pt)]
      [else
       (define m (if forward?
                     (and (<= from limit) (find-forward rx text from limit))
                     (and (>= from limit) (find-backward rx text from limit))))
       (cond
         [(not m) (search-failed what noerror bound forward?)]
         [forward?
          ;; An empty match at the starting point may not repeat forever.
          (loop (if (= (cdar m) (caar m)) (min size (add1 (cdar m))) (cdar m)) (sub1 k) m)]
         [else (loop (sub1 (caar m)) (sub1 k) m)])])))

(defprim (re-search-forward regexp [bound '()] [noerror '()] [count '()])
  (search! (compile-emacs-regexp regexp (fold-search?)) regexp bound noerror count #t))
(defprim (re-search-backward regexp [bound '()] [noerror '()] [count '()])
  (search! (compile-emacs-regexp regexp (fold-search?)) regexp bound noerror count #f))
(defprim (search-forward string [bound '()] [noerror '()] [count '()])
  (search! (compile-emacs-regexp (el-regexp-quote string) (fold-search?)) string bound noerror count #t))
(defprim (search-backward string [bound '()] [noerror '()] [count '()])
  (search! (compile-emacs-regexp (el-regexp-quote string) (fold-search?)) string bound noerror count #f))

(define (looking-at? regexp set?)
  (define text (whole-text))
  (define at (api:buffer-point))
  (define m (regexp-search (compile-emacs-regexp regexp (fold-search?)) text at))
  (cond [(and m (= (caar m) at)) (when set? (match-in-string! m 1)) 't]
        [else '()]))
(defprim (looking-at regexp . _) (looking-at? regexp #t))
(defprim (looking-at-p regexp) (looking-at? regexp #f))
(defprim (looking-back regexp [limit '()] . _)
  (define text (whole-text))
  (define at (api:buffer-point))
  (define rx (compile-emacs-regexp (string-append "\\(?:" regexp "\\)\\'") (fold-search?)))
  (define lo (if (null? limit) 0 (sub1 (max 1 limit))))
  (define m (for/or ([i (in-range at (sub1 lo) -1)])
              (define m (regexp-search rx text i at))
              (and m (= (caar m) i) (= (cdar m) at) m)))
  (cond [m (match-in-string! m 1) 't]
        [else '()]))

(defprim (count-matches regexp [start '()] [end '()] . _)
  (define text (whole-text))
  (define rx (compile-emacs-regexp regexp (fold-search?)))
  (define from (if (null? start) (api:buffer-point) (offset start)))
  (define to (if (null? end) (string-length text) (offset end)))
  (define saved (get-match-data))
  (begin0
    (let loop ([i (min from to)] [n 0])
      (define m (and (<= i (max from to)) (regexp-search rx text i (max from to))))
      (cond [(not m) n]
            [(= (cdar m) (caar m)) (if (>= (cdar m) (max from to)) n (loop (add1 (cdar m)) n))]
            [else (loop (cdar m) (add1 n))]))
    (set-match-data! saved)))

(set-box! replace-match-buffer
          (lambda (newtext fixedcase? literal? subexp)
            (define md (get-match-data))
            (define k (* 2 (if (null? subexp) 0 subexp)))
            (unless (and (> (length md) (add1 k)) (exact-integer? (list-ref md k)))
              (signal 'error (list "replace-match subexpression does not exist" subexp)))
            (define start (sub1 (list-ref md k)))
            (define end (sub1 (list-ref md (add1 k))))
            (define replacement
              (expand-replacement newtext fixedcase? literal?
                                  (lambda (a b) (api:buffer-substring (sub1 a) (sub1 b)))))
            (delete-range! start end)
            (insert-at! start replacement)
            (api:buffer-set-point! (+ start (string-length replacement)))
            ;; Later match-end calls see the end of the replacement.
            (define delta (- (string-length replacement) (- end start)))
            (set-match-data!
             (for/list ([p (in-list md)])
               (if (and (exact-integer? p) (> p end)) (+ p delta) p)))
            '()))

;; ---------------------------------------------------------------------------------------------
;; Filling

(defvar! 'fill-column 70)
(defvar! 'sentence-end-double-space 't)

;; Refill the paragraphs in [a, b): each run of whitespace between words becomes one space or
;; one newline so that lines stay within `fill-column` where words allow.
(defprim (fill-region a b . _)
  (define-values (start end) (region a b))
  (define width (el-symbol-value 'fill-column))
  (define text (api:buffer-substring start end))
  ;; Whitespace runs with their paragraph membership: a run containing a blank line separates
  ;; paragraphs and is left alone.
  (define gaps (regexp-match-positions* #px"[ \t\n]+" text))
  (define edits
    (let loop ([gaps gaps] [col 0] [prev-end 0] [acc '()])
      (cond
        [(null? gaps) acc]
        [else
         (define g (car gaps))
         (define word-before (- (car g) prev-end))
         (define col* (+ col word-before))
         (define run (substring text (car g) (cdr g)))
         (define next-word-end (if (null? (cdr gaps)) (string-length text) (car (cadr gaps))))
         (define next-len (- next-word-end (cdr g)))
         (cond
           [(or (= (car g) 0) (= (cdr g) (string-length text)))
            ;; Leading or trailing whitespace is kept.
            (loop (cdr gaps) 0 (cdr g) acc)]
           [(regexp-match? #px"\n[ \t]*\n" run) (loop (cdr gaps) 0 (cdr g) acc)]
           [(> (+ col* 1 next-len) width)
            (loop (cdr gaps) 0 (cdr g) (if (string=? run "\n") acc (cons (list (car g) (cdr g) "\n") acc)))]
           [else
            (loop (cdr gaps) (add1 col*) (cdr g)
                  (if (string=? run " ") acc (cons (list (car g) (cdr g) " ") acc)))])])))
  ;; `edits` is in reverse order of position, so earlier offsets stay valid.
  (define p (api:buffer-point))
  (for ([e (in-list edits)])
    (delete-range! (+ start (car e)) (+ start (cadr e)))
    (insert-at! (+ start (car e)) (caddr e)))
  (api:buffer-set-point! (min p (api:buffer-point-max)))
  '())
(defprim (fill-paragraph . _)
  (funcall 'fill-region 1 (pmax)))

;; ---------------------------------------------------------------------------------------------
;; Keys. `kbd` returns a vector of events: integers (character code plus Emacs modifier bits)
;; and symbols for function keys.

(define modifier-bits
  (list (cons #\C (arithmetic-shift 1 26)) (cons #\M (arithmetic-shift 1 27))
        (cons #\S (arithmetic-shift 1 25)) (cons #\s (arithmetic-shift 1 23))
        (cons #\H (arithmetic-shift 1 24)) (cons #\A (arithmetic-shift 1 22))))

(define named-chars
  (hash "RET" 13 "TAB" 9 "SPC" 32 "ESC" 27 "DEL" 127 "NUL" 0 "LFD" 10))

(define (key-error desc) (signal 'error (list (format "Invalid key description: ~a" desc))))

;; Parse an Emacs key description ("C-c s", "<f5>", "C-<left>") into a list of events.
(define (parse-key-description desc)
  (append*
   (for/list ([word (in-list (string-split desc))])
     ;; Split leading modifier prefixes.
     (define-values (mods rest)
       (let loop ([w word] [mods '()])
         (cond [(and (>= (string-length w) 3) (char=? (string-ref w 1) #\-)
                     (assv (string-ref w 0) modifier-bits))
                (loop (substring w 2) (cons (string-ref w 0) mods))]
               [else (values (reverse mods) w)])))
     (cond
       [(regexp-match #px"^<(.+)>$" rest)
        => (lambda (m)
             ;; <C-left> style: modifiers inside the brackets.
             (define-values (inner-mods name)
               (let loop ([w (cadr m)] [ms '()])
                 (cond [(and (>= (string-length w) 3) (char=? (string-ref w 1) #\-)
                             (assv (string-ref w 0) modifier-bits))
                        (loop (substring w 2) (cons (string-ref w 0) ms))]
                       [else (values (reverse ms) w)])))
             (define all (append mods inner-mods))
             (cond
               ;; <DEL>, <RET> and the like are the characters, as without brackets.
               [(and (null? inner-mods) (hash-ref named-chars (cadr m) #f))
                => (lambda (code) (list (apply-modifiers code mods)))]
               [else
             (list (string->symbol
                    (string-append (apply string-append (map (lambda (c) (string c #\-)) all)) name)))]))]
       [(hash-ref named-chars rest #f)
        => (lambda (code) (list (apply-modifiers code mods)))]
       [(= (string-length rest) 1)
        (list (apply-modifiers (char->integer (string-ref rest 0)) mods))]
       [(null? mods) (map char->integer (string->list rest))]
       [else (key-error desc)]))))

(define (apply-modifiers code mods)
  (for/fold ([code code]) ([m (in-list mods)])
    (cond
      [(char=? m #\C)
       (cond [(= code 63) 127]
             [(or (<= 64 code 95) (<= 97 code 122)) (bitwise-and code 31)]
             [else (bitwise-ior code (arithmetic-shift 1 26))])]
      [else (bitwise-ior code (cdr (assv m modifier-bits)))])))

(define named-keys
  (hash "return" "RET" "tab" "TAB" "backspace" "DEL" "escape" "ESC" "space" "SPC"
        "delete" "<delete>" "deletechar" "<delete>" "left" "<left>" "right" "<right>"
        "up" "<up>" "down" "<down>" "home" "<home>" "end" "<end>" "prior" "<prior>"
        "next" "<next>"))

;; One event to a chord in protocol section 10 syntax.
(define (event->chord ev)
  (define (prefix c m s sh) (string-append (if c "C-" "") (if m "M-" "") (if s "s-" "") (if sh "S-" "")))
  (cond
    [(exact-integer? ev)
     (define (bit? b) (not (zero? (bitwise-and ev (arithmetic-shift 1 b)))))
     (when (or (bit? 24) (bit? 22)) (key-error ev))
     (define base (bitwise-and ev (sub1 (arithmetic-shift 1 22))))
     (define meta? (bit? 27))
     (define super? (bit? 23))
     (define-values (ctrl? shift? name)
       (cond
         [(= base 9) (values (bit? 26) (bit? 25) "TAB")]
         [(= base 13) (values (bit? 26) (bit? 25) "RET")]
         [(= base 27) (values (bit? 26) (bit? 25) "ESC")]
         [(= base 127) (values (bit? 26) (bit? 25) "DEL")]
         [(= base 32) (values (bit? 26) (bit? 25) "SPC")]
         [(= base 0) (values #t (bit? 25) "@")]
         [(< base 32) (values #t (bit? 25) (string (integer->char (+ base 96))))]
         [else (values (bit? 26) (bit? 25) (string (integer->char base)))]))
     ;; Shift is folded into letters.
     (define letter? (and (= (string-length name) 1) (char-alphabetic? (string-ref name 0))))
     (string-append (prefix ctrl? meta? super? (and shift? (not letter?)))
                    (if (and shift? letter?) (string-upcase name) name))]
    [(symbol? ev)
     (define s (symbol->string ev))
     (define-values (mods name)
       (let loop ([w s] [ms '()])
         (cond [(and (>= (string-length w) 3) (char=? (string-ref w 1) #\-)
                     (assv (string-ref w 0) modifier-bits))
                (loop (substring w 2) (cons (string-ref w 0) ms))]
               [else (values ms w)])))
     (when (or (memv #\H mods) (memv #\A mods)) (key-error ev))
     (define key
       (cond [(hash-ref named-keys name #f)]
             [(regexp-match? #px"^f([1-9]|1[0-2])$" name) (string-append "<" name ">")]
             [else (key-error ev)]))
     (string-append (prefix (memv #\C mods) (memv #\M mods) (memv #\s mods) (memv #\S mods)) key)]
    [else (key-error ev)]))

;; A key sequence (vector of events, string of characters, or list form) in protocol syntax.
(define (key->protocol key)
  (define events
    (cond [(vector? key) (vector->list key)]
          [(string? key) (map char->integer (string->list key))]
          [else (wrong-type 'arrayp key)]))
  (when (null? events) (key-error key))
  (string-join (map (lambda (ev)
                      (event->chord
                       (cond
                         ;; [(control ?c)] style.
                         [(pair? ev)
                          (define l (list-copy* ev))
                          (define base (last l))
                          (define mods (map (lambda (m)
                                              (case m
                                                [(control) #\C] [(meta) #\M] [(shift) #\S]
                                                [(super) #\s] [(hyper) #\H] [(alt) #\A]
                                                [else (key-error key)]))
                                            (drop-right l 1)))
                          (if (symbol? base)
                              (string->symbol
                               (string-append (apply string-append (map (lambda (c) (string c #\-)) mods))
                                              (symbol->string base)))
                              (apply-modifiers base mods))]
                         [else ev])))
                    events)
               " "))

(define global-map (list 'keymap))
(defvar! 'global-map global-map)

;; Bind through the package loader when one is collecting (core.rkt).
(define (bind! layer key name)
  (define b (current-key-binder))
  (if b (b layer key name) (api:bind-key! layer key name)))

(define (command-name cmd)
  (cond [(null? cmd) (signal 'error (list "Unbinding keys is not supported"))]
        [(symbol? cmd) (symbol->string cmd)]
        [else (signal 'error (list "Only named commands can be bound to keys"))]))

(defprim (kbd desc) (list->vector (parse-key-description desc)))
;; Keyboard macros (spec/input/kmacro.md R121): the core records and plays them; a macro
;; is a key vector or string, sent as protocol keys. The playback runs after the command
;; that asks, not inside it as GNU Emacs's does.
(defprim (execute-kbd-macro macro . rest)
  (define count (if (and (pair? rest) (exact-integer? (car rest))) (car rest) 1))
  (when (< count 0) (wrong-type 'natnump count))
  ;; A symbol names a macro; a string or vector is keys (spec/input/kmacro.md D14).
  (if (symbol? macro)
      (api:run-command "execute-kbd-macro" (symbol->string macro) count #t)
      (api:run-command "execute-kbd-macro" (key->protocol macro) count))
  '())
(defprim (start-kbd-macro . rest)
  (if (and (pair? rest) (not (null? (car rest))))
      (api:run-command "start-kbd-macro" #t)
      (api:run-command "start-kbd-macro"))
  '())
(defprim (end-kbd-macro . rest)
  (if (and (pair? rest) (exact-integer? (car rest)))
      (api:run-command "end-kbd-macro" (car rest))
      (api:run-command "end-kbd-macro"))
  '())
(defprim (call-last-kbd-macro . rest)
  (define count (if (and (pair? rest) (exact-integer? (car rest))) (car rest) 1))
  (api:run-command "call-last-kbd-macro" #:prefix-arg count)
  '())
(defprim (key-parse desc) (list->vector (parse-key-description desc)))
(defprim (key-description key . _) (key->protocol key))
(defprim (key-valid-p desc)
  (bool (with-handlers ([exn:fail? (lambda (e) #f)])
          (key->protocol (list->vector (parse-key-description desc))))))
(defprim (global-set-key key cmd)
  (bind! "global" (key->protocol key) (command-name cmd))
  cmd)
(defprim (keymap-global-set desc cmd . _)
  (bind! "global" (key->protocol (list->vector (parse-key-description desc))) (command-name cmd))
  cmd)
(defprim (current-global-map) global-map)
(defprim (make-sparse-keymap . _) (list 'keymap))
(defprim (make-keymap . _) (list 'keymap))
(defprim (keymapp x) (bool (and (pair? x) (eq? (car x) 'keymap))))
(define (define-key! map key cmd)
  (unless (and (pair? map) (eq? (car map) 'keymap)) (wrong-type 'keymapp map))
  (define k (key->protocol key))
  (cond [(eq? map global-map) (bind! "global" k (command-name cmd))]
        ;; Other keymaps are recorded as data only; there is one layer for now.
        [else (setcdr! map (cons (cons k cmd) (cdr map)))])
  cmd)
(defprim (define-key map key cmd . _) (define-key! map key cmd))
(defprim (keymap-set map desc cmd)
  (define-key! map (list->vector (parse-key-description desc)) cmd))
