#lang racket/base
;; Elisp libraries as edom packages: tier 1 of docs/design/decisions/elisp-lite.md (C-14 to C-18).
;;
;;   (elisp-package-load "path/to/lib.el")     a file
;;   (elisp-package-load "path/to/lib/")       a directory: its lib.el, or its one .el file
;;
;; A library is loaded unmodified, as a guarded package (runtime/package.rkt): while it
;; loads, and whenever its commands run, it reaches files only in its own directory (plus
;; what the owner granted), no network and no programs. `require` looks for features not
;; yet provided in that directory alone, so a library's dependencies are loaded first, as
;; packages of their own.
;;
;; After loading, the library's code is checked (analyze.rkt) for functions it calls that
;; elisp-lite does not have, and `interactive` codes that need a prompt. A command that can
;; reach one of them is refused: it is not registered, and the package's report lists it
;; with what it lacks, rather than failing later in the middle of a command. The other
;; missing functions are listed as warnings (they sit in code no command reaches, such as
;; a font-lock helper). With `#:strict? #t` anything missing refuses the whole package,
;; and what it defined is taken back. `#:allow` names functions the owner accepts as
;; missing (calls to them signal void-function).
;;
;; Interactive functions become edom commands. Their effect class is declared with
;; `(declare (edom-effect CLASS))`, given with `#:effects`, or inferred from the
;; primitives they reach: `local` at least, `reversible` if they can edit a buffer,
;; `external` if they can change files or run the core's commands. Key bindings the
;; library makes itself (`global-set-key`) are applied after the check.

(require racket/list
         racket/string
         racket/file
         racket/path
         "core.rkt"
         "read.rkt"
         (only-in "compile.rkt" special-form?)
         "analyze.rkt"
         "main.rkt"
         (only-in "../runtime/api.rkt" register-command! register-package! bind-key! effect-class?
                  register-setting! on-setting-change!)
         (only-in "../runtime/package.rkt" guard-package! call-as-package)
         (only-in "../runtime/source-path.rkt" source-file-string))

(provide (protect-out elisp-package-load
         (struct-out elisp-package)
         (struct-out exn:fail:elisp-package)
         elisp-packages
         elisp-package-command-effect
         primitive-effect))

;; A loaded package. `commands` is a list of (name effect reason); reason is the
;; primitive that raised the inferred class, or 'declared / 'given. `refused` lists the
;; commands not registered: (name . what-they-lack). `missing` lists the functions it calls
;; that do not exist: (function . callers). `options` lists the user options it defines:
;; (symbol type group).
(struct elisp-package (name file files features commands refused missing options load-ms)
  #:transparent)

;; The load was refused (strict): `missing` is a list of (function . callers).
(struct exn:fail:elisp-package exn:fail (missing))

;; name -> elisp-package, every package loaded so far.
(define loaded (make-hash))
(define (elisp-packages) (hash-values loaded))

;; ---------------------------------------------------------------------------------------------
;; Effect classes of primitives (protocol section 8). Anything not listed is `pure`, except
;; the motion primitives, which move point (`local`); a command is at least `local`.

(define reversible-primitives
  '(insert insert-before-markers insert-and-inherit insert-char insert-for-yank newline
    delete-region delete-and-extract-region delete-char delete-backward-char erase-buffer
    replace-match upcase-region downcase-region capitalize-region upcase-word downcase-word
    capitalize-word kill-region kill-line kill-whole-line kill-word backward-kill-word yank
    transpose-lines fill-region fill-paragraph insert-file-contents
    insert-file-contents-literally move-to-column indent-to))

(define external-primitives
  '(write-region append-to-file delete-file rename-file copy-file copy-directory
    make-directory delete-directory make-symbolic-link set-file-modes set-file-times
    make-temp-file make-empty-file edom-run-command edom-kill-buffer))

(define (primitive-effect sym)
  (cond [(memq sym external-primitives) 'external]
        [(memq sym reversible-primitives) 'reversible]
        [else #f]))

(define (stronger a b)
  (define order '(pure local reversible external))
  (if (> (length (memq a order)) (length (memq b order))) b a))

;; function -> the functions it names, for every function defined by a package so far.
(define callees (make-hasheq))

;; The class a function can cause, and the primitive that causes it: (values class
;; primitive-or-#f). Follows calls through functions defined by Elisp packages.
(define (reach-effect fn)
  (define seen (make-hasheq))
  (let loop ([fn fn])
    (cond
      [(hash-ref seen fn #f) (values 'local #f)]
      [else
       (hash-set! seen fn #t)
       (define own (primitive-effect fn))
       (for/fold ([class (or own 'local)] [why (and own fn)])
                 ([g (in-list (hash-ref callees fn '()))])
         (define-values (c w) (loop g))
         (if (eq? (stronger class c) class) (values class why) (values c w)))])))

(define (elisp-package-command-effect name)
  (for*/first ([p (in-hash-values loaded)]
               [c (in-list (elisp-package-commands p))]
               #:when (equal? (car c) name))
    (cadr c)))

;; ---------------------------------------------------------------------------------------------
;; Loading

;; (edom--call-with-load-path DIRS THUNK): THUNK with `load-path` bound to DIRS.
(defprim (edom--call-with-load-path dirs thunk)
  (with-dynamic ([(sym-cell 'load-path) dirs]) (funcall thunk)))

(define (main-file path)
  (cond
    [(directory-exists? path)
     (define dir (path->directory-path path))
     (define own (build-path dir (string-append (path->string (file-name-from-path (simplify-path path))) ".el")))
     (define candidates
       (filter (lambda (f) (and (regexp-match? #rx"[.]el$" (path->string f))
                                (not (regexp-match? #rx"-tests?[.]el$|^\\.|-pkg[.]el$|-autoloads[.]el$"
                                                    (path->string f)))))
               (directory-list dir)))
     (cond [(file-exists? own) own]
           [(= (length candidates) 1) (build-path dir (car candidates))]
           [else (raise-user-error 'elisp-package-load
                                   "~a: no ~a and not exactly one .el file (found ~a)"
                                   path (file-name-from-path own) candidates)])]
    [(file-exists? path) path]
    [else (raise-user-error 'elisp-package-load "~a: no such file or directory" path)]))

(define (format-missing missing)
  (string-join
   (for/list ([m (in-list missing)])
     (format "  ~a (called by ~a)" (car m)
             (string-join (map (lambda (w) (if (eq? w 'top-level) "top-level code" (format "~a" w)))
                               (take (cdr m) (min 4 (length (cdr m)))))
                          ", ")))
   "\n"))

;; Functions every package tests with `fboundp`: absent on purpose.
(define guarded-calls (make-hasheq))

(define (missing? s allowed)
  (not (or (el-function s) (el-macro? s) (special-form? s)
           (hash-ref guarded-calls s #f) (memq s allowed))))

;; What function `fn` can reach that is missing, through the functions packages defined.
(define (reach-missing fn allowed)
  (define seen (make-hasheq))
  (define found '())
  (let loop ([fn fn])
    (unless (hash-ref seen fn #f)
      (hash-set! seen fn #t)
      (when (missing? fn allowed) (set! found (cons fn found)))
      (for-each loop (hash-ref callees fn '()))))
  (sort found symbol<?))

;; Load the Elisp library at `path` (a file or a directory) as a package. `#:allow` lists
;; functions that may be missing; `#:effects` maps command names (symbols or strings) to
;; effect classes, overriding what is declared or inferred; `#:strict? #t` refuses the
;; whole package when anything is missing; `#:guard? #f` loads it with the caller's rights
;; (tests, or a library the owner vouches for). `#:owner NAME` loads a library the owner
;; approved to run as him (spec/security/principals.md#R72): unguarded, but a package of
;; its own named NAME, its commands and options its own. Returns an elisp-package or raises
;; exn:fail:elisp-package.
(define (elisp-package-load path #:allow [allow '()] #:effects [effects '()]
                            #:strict? [strict? #f] #:guard? [guard?* #t]
                            #:name [given-name #f] #:owner [owner-name #f])
  (define guard? (and guard?* (not owner-name)))
  ;; Loaded, registered and declared as a package of its own: guarded, or the owner's.
  (define as-package? (or guard? (and owner-name #t)))
  (define complete (simplify-path (path->complete-path path)))
  (define file (simplify-path (main-file complete)))
  (define dir (let-values ([(d _n _) (split-path file)]) (path->string d)))
  (define name (cond
                 [owner-name owner-name]
                 [guard? (let-values ([(n _i) (guard-package! complete #:name given-name)]) n)]
                 [else (source-file-string complete)]))
  (define features-before (el-value 'features))
  (define options-before (el-value 'edom-custom-variables))
  (define commands '())
  (define bindings '())
  (define files '())
  (define t0 (current-inexact-milliseconds))
  (define (load!)
    (parameterize ([current-command-registrar
                    (lambda c (set! commands (cons c commands)))]
                   [current-key-binder
                    (lambda b (set! bindings (cons b bindings)))]
                   [current-load-recorder
                    (lambda (p) (set! files (cons (path->string (simplify-path (path->complete-path p))) files)))])
      ;; `require` searches the package's own directory only.
      (el-call 'edom--call-with-load-path (list dir)
               (lambda () (el-load (path->string file))))))
  (with-handlers ([exn:fail? (lambda (e) (roll-back! features-before '()) (raise e))])
    (if as-package? (call-as-package name load!) (load!)))
  (define load-ms (- (current-inexact-milliseconds) t0))
  (define loaded-files (reverse files))

  ;; Check what it calls.
  (define forms (append* (for/list ([f (in-list loaded-files)]) (el-read-all (file->string f)))))
  (define graph (call-graph forms))
  (for ([(s _) (in-hash (fboundp-guards forms))]) (hash-set! guarded-calls s #t))
  (define allowed (map (lambda (a) (if (string? a) (string->symbol a) a)) allow))
  (define missing
    (sort (for/list ([(s where) (in-hash (file-calls forms))] #:when (missing? s allowed))
            (cons s (reverse where)))
          symbol<? #:key car))
  (define prompts (unsupported-interactive forms allowed))
  (when (and strict? (or (pair? missing) (pair? prompts)))
    (roll-back! features-before (filter-map car graph))
    (raise (exn:fail:elisp-package
            (format "elisp-package-load: ~a needs what elisp-lite does not have (tier 1, docs/design/decisions/elisp-lite.md C-14):\n~a"
                    name (format-missing (append missing prompts)))
            (current-continuation-marks)
            (append missing prompts))))

  ;; Declare it a package of the registry (protocol 9, decision 0050) before its commands,
  ;; so they are listed, enabled and disabled with it. Only a guarded library is: one loaded
  ;; with the caller's rights defines its commands as the caller's.
  (define package-name
    (and as-package?
         (let ([features-now (for/list ([f (in-list (el-value 'features))]
                                        #:unless (memq f features-before))
                               f)])
           (declare-elisp-package! name file features-now))))

  ;; Register its commands that have what they need, with their effect classes, as the
  ;; package; refuse the others.
  (for ([entry (in-list graph)] #:when (car entry))
    (hash-set! callees (car entry) (cdr entry)))
  (define-values (registered refused)
    (for/fold ([ok '()] [no '()] #:result (values (reverse ok) (reverse no)))
              ([c (in-list (reverse commands))])
      (define-values (cname declared doc src line proc) (apply values c))
      (define sym (string->symbol cname))
      (define lacks (append (reach-missing sym allowed)
                            (for/list ([p (in-list prompts)] #:when (memq sym (cdr p))) (car p))))
      (cond
        [(pair? lacks) (values ok (cons (cons cname lacks) no))]
        [else
         (define given (assoc cname effects (lambda (a b) (equal? (format "~a" a) (format "~a" b)))))
         (define-values (effect why)
           (cond [given (values (cdr given) 'given)]
                 [declared (values declared 'declared)]
                 [else (reach-effect sym)]))
         (unless (effect-class? effect)
           (raise-user-error 'elisp-package-load "~a: not an effect class: ~a" cname effect))
         (define (register!) (register-command! cname effect doc src line proc))
         (if as-package? (call-as-package name register!) (register!))
         (values (cons (list cname effect why) ok) no)])))
  (define refused-names (map car refused))
  (for ([b (in-list (reverse bindings))] #:unless (member (caddr b) refused-names))
    (apply bind-key! b))
  (define new-options
    (let ([before (if (pair? options-before) (map car options-before) '())])
      (for/list ([o (in-list (el-value 'edom-custom-variables))]
                 #:unless (memq (car o) before)
                 #:when (member (cadr o) loaded-files))
        (list (car o) (caddr o) (cadddr o)))))
  ;; Its user options are settings of the package (decision 0055), `package/option`.
  (when package-name
    (call-as-package name
                     (lambda ()
                       (for ([o (in-list (reverse new-options))])
                         (declare-option! package-name (car o) (cadr o) loaded-files)))))
  (define new-features
    (for/list ([f (in-list (el-value 'features))] #:unless (memq f features-before)) f))
  (define pkg (elisp-package name (path->string file) loaded-files new-features registered
                             refused missing (reverse new-options) load-ms))
  (hash-set! loaded name pkg)
  pkg)

;; The names of the Elisp packages declared so far, for their users' dependencies.
(define declared-names (make-hash))

;; Its header, as package.el reads it: the description after `---` on the first line, the
;; `Version:` (or `Package-Version:`) and the `Package-Requires:` list.
(define (library-header file)
  (define text (with-handlers ([exn:fail? (lambda (e) "")]) (file->string file)))
  (define head (if (> (string-length text) 8000) (substring text 0 8000) text))
  (define description
    (let ([m (regexp-match #px"^;;;[^\n]*?---[ \t]*([^\n]*?)[ \t]*(?:-[*]-[^\n]*)?(?:\n|$)" head)])
      (if m (cadr m) "")))
  (define version
    (let ([m (regexp-match #px"(?mi:^;;+[ \t]*(?:package-)?version:[ \t]*([^ \t\n]+))" head)])
      (if m (cadr m) "0")))
  (define requires
    (let ([m (regexp-match #px"(?mi:^;;+[ \t]*package-requires:[ \t]*([^\n]*))" head)])
      (or (and m
               (with-handlers ([exn:fail? (lambda (e) #f)])
                 (define v (read (open-input-string (cadr m))))
                 (and (list? v)
                      (for/list ([r (in-list v)] #:when (and (pair? r) (symbol? (car r))))
                        (symbol->string (car r))))))
          '())))
  (values description version requires))

;; Send the library's manifest: named after its feature (the one named as its file, else
;; the first it provided, else its file), needing the packages its `Package-Requires:`
;; names that were loaded as packages before it (`emacs`, and libraries elisp-lite has
;; built in, are not packages).
(define (declare-elisp-package! source file features)
  (define stem (regexp-replace #rx"[.]el$" (path->string (file-name-from-path file)) ""))
  (define name
    (cond [(memq (string->symbol stem) features) stem]
          [(pair? features) (symbol->string (car features))]
          [else stem]))
  (define-values (description version requires) (library-header file))
  (define depends
    (for/list ([r (in-list requires)] #:when (hash-ref declared-names r #f) #:unless (equal? r name))
      r))
  (hash-set! declared-names name #t)
  (register-package! name 'elisp version description depends source)
  name)

;; ---------------------------------------------------------------------------------------------
;; User options as settings (decision 0055)

;; The setting type of a `:type`, where there is an obvious one, and how a value of the
;; setting is turned back into Elisp: (values TYPE ->EL). Anything else is `value`.
(define (option-type t)
  (define (simple t)
    (case t
      [(boolean) (values 'bool (lambda (v) (if (eq? v #t) 't '())))]
      [(integer natnum) (values 'int values)]
      [(number float) (values 'number (lambda (v) (if (string? v) (or (string->number v) v) v)))]
      [(string regexp) (values 'string values)]
      [(file directory) (values 'path values)]
      [else (values #f #f)]))
  (define (const-value c)
    ;; (const X), (const :tag "..." X): X when it is a symbol, a string, nil or t.
    (and (pair? c) (eq? (car c) 'const) (list? c)
         (let ([x (last c)])
           (and (or (symbol? x) (string? x) (null? x)) (list x)))))
  (cond
    [(symbol? t) (simple t)]
    [(and (pair? t) (memq (car t) '(choice radio)) (list? t))
     (define consts (map const-value (filter pair? (cdr t))))
     (cond
       [(and (pair? consts) (andmap values consts) (= (length consts) (length (filter pair? (cdr t)))))
        (define xs (map car consts))
        (define names (for/list ([x (in-list xs)])
                        (cond [(null? x) "nil"] [(symbol? x) (symbol->string x)] [else x])))
        (values `(choice ,@names)
                (lambda (v)
                  (or (for/first ([x (in-list xs)] [n (in-list names)] #:when (equal? n v)) x)
                      v)))]
       [else (values #f #f)])]
    [(and (pair? t) (eq? (car t) 'repeat) (= (length t) 2))
     (define-values (item ->el) (option-type (cadr t)))
     (if item
         (values `(list-of ,item) (lambda (v) (if (list? v) (map ->el v) v)))
         (values #f #f))]
    [else (values #f #f)]))

;; An Elisp value as a value of a setting of `kind`, or 'fail when it has none (a vector,
;; a function, a value the kind does not take).
(define (el->setting v kind)
  (let/ec fail
    (define converted
      (let loop ([v v] [kind kind])
        (cond
          [(eq? kind 'bool)
           (cond [(or (null? v) (eq? v #f)) #f] [(eq? v 't) #t] [else (fail 'fail)])]
          [(null? v) '()]
          [(eq? v 't) #t]
          [(exact-integer? v) v]
          [(real? v) (number->string (exact->inexact v))]
          [(string? v) (string->immutable-string v)]
          [(symbol? v) (symbol->string v)]
          [(list? v)
           (define item (if (and (pair? kind) (eq? (car kind) 'list-of)) (cadr kind) 'value))
           (for/list ([x (in-list v)]) (loop x item))]
          [else (fail 'fail)])))
    (when (and (pair? kind) (eq? (car kind) 'choice)
               (not (null? converted))
               (not (member (if (eq? converted #t) "t" converted) (cdr kind))))
      (fail 'fail))
    converted))

;; A setting's value back as Elisp, for an option of type `value`: a string stands for a
;; symbol when the option holds a symbol now.
(define ((value->el sym) v)
  (let loop ([v v] [now (el-value sym)])
    (cond
      [(eq? v #t) 't]
      [(eq? v #f) '()]
      [(and (string? v) (symbol? now) (not (null? now))) (string->symbol v)]
      [(string? v) (string-copy v)]
      [(list? v) (map (lambda (x) (loop x #f)) v)]
      [else v])))

;; The line of `(defcustom SYM` in the library's files, or 1.
(define (option-line sym files)
  (define rx (regexp (string-append "\\(defcustom[ \t\n]+" (regexp-quote (symbol->string sym)) "[ \t\n)]")))
  (or (for*/first ([f (in-list files)]
                   [m (in-value (with-handlers ([exn:fail? (lambda (e) #f)])
                                  (regexp-match-positions rx (file->string f))))]
                   #:when m)
        (add1 (length (regexp-match-positions* #rx"\n" (substring (file->string f) 0 (caar m))))))
      1))

;; Send option `sym` as a setting of the package under its own name, as Emacs names it
;; (decision 0133), its value now as the default, and have the option follow the setting
;; when it is set (`setopt`).
(define (declare-option! package sym type files)
  (define value (el-value sym))
  (define-values (kind0 ->el0) (option-type type))
  (define converted0 (if kind0 (el->setting value kind0) 'fail))
  (define-values (kind ->el converted)
    (if (eq? converted0 'fail)
        (values 'value (value->el sym) (el->setting value 'value))
        (values kind0 ->el0 converted0)))
  (unless (eq? converted 'fail)
    (define name (symbol->string sym))
    (define doc
      (let ([d (el-call 'get sym 'variable-documentation)])
        (if (string? d) (string->immutable-string d) "")))
    (define file (if (pair? files) (car files) ""))
    (on-setting-change! name (lambda (v) (el-call 'customize-set-variable sym (->el v))))
    (register-setting! name kind converted doc #f
                       (if (string=? file "") "unknown" (source-file-string file))
                       (option-line sym files))))

;; Undo a refused or failed load: the features it provided and the functions it defined.
(define (roll-back! features-before defined)
  (el-set! 'features (filter (lambda (f) (memq f features-before)) (el-value 'features)))
  (for ([s (in-list defined)]) (el-call 'fmakunbound s)))

;; `interactive` codes that read input elisp-lite has no prompt for:
;; ((interactive "CODE") . commands).
(define supported-codes (string->list "pPdrmi"))
(define (unsupported-interactive forms allowed)
  (define found (make-hash))
  (let loop ([x forms] [fn #f])
    (when (pair? x)
      (define fn* (if (and (eq? (car x) 'defun) (pair? (cdr x)) (symbol? (cadr x))) (cadr x) fn))
      (when (and (eq? (car x) 'interactive) (pair? (cdr x)) (string? (cadr x)))
        (for ([line (in-list (regexp-split #rx"\n" (regexp-replace #rx"^[*@^]+" (cadr x) "")))]
              #:unless (string=? line "")
              #:unless (memv (string-ref line 0) supported-codes))
          (define code (string->symbol (format "(interactive \"~a\")" (substring line 0 1))))
          (unless (memq code allowed)
            (hash-update! found code (lambda (l) (cons (or fn* 'top-level) l)) '()))))
      (loop (car x) fn*)
      (loop (cdr x) fn*)))
  (for/list ([(k v) (in-hash found)]) (cons k (reverse v))))
