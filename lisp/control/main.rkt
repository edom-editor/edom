#lang racket/base
;; The control Lisp (name TBD): the module language behind `#lang control`.
;;
;; A small Racket-hosted s-expression language for defining editor commands. A module written
;; in it sees exactly the bindings provided below: `define-command`, `keymap-set`, the buffer API
;; and a fixed selection of Racket's definitions, conditionals, lets, strings, characters, lists
;; and arithmetic. `require` takes only sibling files (`(require "keys.rkt")`), so that an
;; init file can be split up (decision 0035); otherwise the surface grows by adding to this
;; file.
;;
;; Configuration (decision 0035) reads as a list of keys and settings:
;;
;;   (leader "b y" copy-whole-buffer-to-clipboard "Copy buffer")   ; SPC b y, labelled
;;   (leader-group "b" "Buffer")                                   ; names the prefix SPC b
;;   (leader "b y" #f)                                             ; takes SPC b y away
;;   (define-keys global-map "s-h" workspace-left "s-l" workspace-right)
;;   (evil-define-key 'insert vterm-mode-map "M-h" windmove-left)
;;   (keymap-set global-map "C-c u" upcase-word)                    ; one key, as Emacs's
;;   (keymap-label global-map "C-x r" "registers")
;;   (setopt theme 'ember font "JuliaMono" key-repeat '(180 20))
;;   (setopt helia-author "me")                                    ; a package's setting
;;   (global-display-line-numbers-mode 1)                          ; a mode, as a function
;;
;; A command is written as its name: a command defined in this file with `define-command`,
;; or any other command of the core or a front end, which need not exist yet; or as a
;; symbol or a command value, anywhere a command is expected (decision 0059). A keymap is
;; named by Emacs's symbol for it (decision 0136): `global-map`, `evil-normal-state-map`,
;; `dired-mode-map`, `NAME-mode-map` of every mode.
;;
;; Positions are 1-based, as Emacs's (decision 0130): `(point-min)` is 1. The runtime's
;; buffer API (runtime/api.rkt) and the protocol count from 0; every function here converts
;; at that boundary.
;;
;; False is `#f` and `'()` (`nil`), as in Emacs (decision 0132): the conditionals here (`if`,
;; `when`, `unless`, `cond`, `and`, `or`, `not`, `while`) take both as false. `t` is `#t`.
;;
;; A command reads how it was invoked with `(prefix-arg)`, the numeric prefix argument (`C-u`,
;; digits, or a count in evil normal state) or #f when none was typed; `(prefix-numeric-value)`,
;; the same with 1 standing in for #f, which is what a repeat count wants; and `(invoke-args)`,
;; the list of arguments the invoke carried (empty when a key ran the command). These come from
;; the runtime's invoke context (`current-invoke-context` in runtime/api.rkt). A command called
;; from another command's body sees its caller's values.

(require (for-syntax racket/base
                     racket/list
                     racket/match
                     racket/string
                     syntax/parse
                     syntax/transformer)
         racket/list
         racket/string
         (only-in racket/match match)
         (only-in "../runtime/package.rkt" current-file-refusal-deferred exn:fail:guard-refused?)
         (rename-in "../runtime/api.rkt"
                    [buffer-substring api:buffer-substring]
                    [run-command api:run-command]
                    [call-function api:call-function]
                    [register-function! api:register-function!]
                   [registry-advisable api:registry-advisable]
                    [advice-add api:advice-add]
                    [advice-remove api:advice-remove]
                    [advice-member-p api:advice-member-p]
                    [advice-mapc api:advice-mapc]
                    [add-hook api:add-hook]
                    [remove-hook api:remove-hook]
                    [run-hook-with-args api:run-hook-with-args]
                    [provide-service api:provide-service]
                    [service-set api:service-set]
                    [buffer-set-position! api:buffer-set-position!]
                    [buffer-position-at api:buffer-position-at]
                    [buffer-offset-of api:buffer-offset-of]
                    [element-info-start api:element-start]
                    [process-send api:process-send]
                    [process-close-input api:process-close-input]
                    [process-kill api:process-kill]
                    [element-info-id element-id]
                    [element-info-tag element-tag]
                    [element-info-role element-role]
                    [element-info-attributes element-attributes])
         "../runtime/error.rkt"
         "format.rkt"
         "text.rkt"
         (prefix-in lib: "library.rkt")
         "condition.rkt"
         (only-in racket/port port->string)
         (only-in racket/base [getenv racket:getenv])
         (only-in "../runtime/wire.rkt" op-set-prop)
         (only-in "../runtime/wire.rkt"
                  hook? hook-buffer hook-rev hook-source hook-changes hook-kind hook-tree)
         (only-in "../runtime/package.rkt" current-package check-unconfined! store-package-name
                  add-package-config! package-guarded? call-with-owner-library)
         "../runtime/source-path.rkt"
         "../runtime/variables.rkt")

(provide
 ;; Module language plumbing. `#%app` and `#%top` make a mode's name a function and a
 ;; variable, as Emacs's are: (global-display-line-numbers-mode 1), (if auto-fill-mode ...).
 (rename-out [control-module-begin #%module-begin]
             [control-app #%app]
             [control-top #%top])
 #%datum #%top-interaction

 ;; Splitting a configuration into files.
 (rename-out [sibling-require require]
             [sibling-load load])

 ;; Commands (decision 0059). Anywhere a command is expected it may be written as its name
 ;; (in the key forms), a symbol ('upcase-word) or a command value.
 define-command
 run-command
 command?
 command-name

 ;; Functions of the export registry (decision 0184): `define-function` makes one any
 ;; language calls by name; a name this file does not define, called, is the registry's
 ;; (`(magit-get-current-branch)`), and so is a symbol given to `funcall`.
 define-function
 funcall

 ;; Keys (decision 0059): the keymap first, then the key, then the command or the label,
 ;; as Emacs's (keymap-set KEYMAP KEY DEFINITION); a keymap is named by Emacs's symbol for
 ;; it (decision 0136). A command of #f unbinds the key. The leader forms are the same with
 ;; evil's leader map filled in and "SPC " before the key.
 keymap-set
 keymap-unset
 define-keys
 keymap-label
 leader
 leader-unset
 leader-group
 localleader

 ;; Settings (decisions 0053, 0054, 0133): `setopt` sets the core's (`font`) and the
 ;; packages' (`helia-author`), checked against their types; `setq-local` a buffer's own.
 setopt
 setq-local
 define-setting
 symbol-value

 ;; The echo area and the minibuffer (decisions 0059, 0075): `message` says a line and
 ;; returns it; the readers return the owner's answer to the command that asks, which waits
 ;; while nothing else does (invariant 5). Leaving a prompt (C-g) signals `quit`, which
 ;; `condition-case` catches.
 message
 ;; Keyboard macros (decision 0173, spec/input/kmacro.md): Emacs's functions over the
 ;; core's recorder and player. Keys are text as `kbd` reads it ("C-a hello SPC RET");
 ;; `(symbol-value 'last-kbd-macro)`, `'defining-kbd-macro` and `'executing-kbd-macro`
 ;; read Emacs's variables.
 kbd
 start-kbd-macro
 end-kbd-macro
 execute-kbd-macro
 call-last-kbd-macro
 name-last-kbd-macro
 insert-kbd-macro
 define-kbd-macro
 ;; evil's registers (spec/input/evil.md R110 to R139): (evil-set-register #\a "text").
 evil-set-register
 ;; Progress reporters (decision 0102): what a long command shows in the mode line.
 make-progress-reporter
 progress-reporter-update
 progress-reporter-done
 read-string
 completing-read
 minibuffer-contents
 minibuffer-set-candidates
 y-or-n-p
 yes-or-no-p
 read-number
 read-passwd
 read-file-name
 read-directory-name
 read-char
 read-buffer
 region-beginning
 region-end
 use-region-p
 region-active-p
 condition-case
 error-message-string
 ignore-errors
 unwind-protect
 signal

 ;; Packages (decision 0039): native commands, from an init file or a command.
 ;; `define-package` declares the file a package of the registry (decision 0050).
 define-package
 ;; `use-package` declares a package to fetch, trust and load, or configures one edom has
 ;; (decision 0065).
 use-package
 package-enable
 package-disable
 packages

 ;; Elisp libraries loaded as packages (docs/design/decisions/elisp-lite.md C-15).
 elisp-package

 ;; Invocation context.
 prefix-arg
 prefix-numeric-value
 invoke-args

 ;; Buffer API, 1-based (decision 0130).
 point
 point-min
 point-max
 goto-char
 insert
 delete-region
 buffer-substring
 char-after
 char-before
 get-text-property
 word-char?
 word-at
 scan-forward
 scan-backward

 ;; The tree (runtime/api.rkt): nodes, positions as (node . offset), tree edits, hooks.
 current-buffer-id
 command-focus
 focused-node
 buffer-document
 buffer-revision
 buffer-position
 buffer-position-at
 buffer-offset-of
 (rename-out [api:buffer-set-position! set-buffer-position])
 node-kind
 node-tag
 node-role
 node-authority
 node-parent
 node-children
 node-attributes
 node-attribute
 node-text
 element-by-id
 node-insert!
 node-remove!
 node-move!
 node-set-attribute!

 ;; Hooks (decision 0056): (add-hook 'after-save-hook f), (remove-hook 'after-save-hook f),
 ;; with Emacs's names; describe-variable lists them and what runs on each. A hook's
 ;; functions run with its buffer current and may run commands (decisions 0121, 0122): a
 ;; command named in a hook, (add-hook 'prog-mode-hook #'display-line-numbers-mode), runs
 ;; as one. `#'NAME` is Emacs's (function NAME): a function this Lisp defines, else the
 ;; command NAME.
 add-hook
 remove-hook
 hook-functions
 ;; Hooks of the registry (decision 0186): (define-hook NAME "doc" #:args (ARG ...)) makes
 ;; one any language hears; its package runs it with (run-hooks 'NAME) or
 ;; (run-hook-with-args 'NAME ARG ...), Emacs's: its functions, in every runtime, run once
 ;; the code that runs it is done. Only its package and the owner's code run it.
 define-hook
 run-hooks
 run-hook-with-args
 ;; Services answered from Lisp (decision 0186): (provide-service 'annotate 'FUNCTION) has a
 ;; function this file defines answer later; (service-set 'mode-name BUFFER "Name") pushes
 ;; the answer of one the core asks while drawing (#f for BUFFER: every buffer's; '() as the
 ;; value takes it back).
 provide-service
 service-set
 function
 (rename-out [function syntax])
 ;; What `after-change-functions` functions are called with: a transaction of the log.
 transaction?
 transaction-buffer
 transaction-revision
 transaction-source
 transaction-changes
 transaction-kind
 transaction-tree

 ;; Minor modes (decisions 0057, 0123): (define-minor-mode NAME "doc" [#:global #t]
 ;; [#:lighter " X"] [#:keymap K] [#:init-value V] [#:after-hook FORM] BODY ...); the core
 ;; makes the command NAME, the setting NAME, the hooks NAME-hook, NAME-on-hook and
 ;; NAME-off-hook and the keymap NAME-map; BODY runs in the command that turned the mode on
 ;; or off, with the buffer current. NAME reads whether it is on; (NAME ARG) runs it.
 define-minor-mode
 ;; evil's (evil-define-key STATE MAP KEY DEF ...): keys of MAP's layer for STATE.
 evil-define-key

 ;; Major modes (decision 0061): (define-derived-mode NAME PARENT "doc" [#:lighter "Name"]
 ;; [#:keymap MAP] BODY ...); `major-mode` is the current buffer's, `derived-mode-p` asks
 ;; whether it derives from one; `auto-mode-alist` maps file names to modes.
 define-derived-mode
 major-mode
 derived-mode-p
 add-to-list

 ;; Advice (decisions 0060, 0077): (advice-add 'NAME :around F [PROPS]) and Emacs's other
 ;; combinators, on a command (native or Lisp) or a function this Lisp defined;
 ;; (advice-remove 'NAME F); `advice-mapc` walks it.
 advice-add
 advice-remove
 advice-member-p
 advice-mapc

 ;; The current buffer for a while (decision 0063), and point kept, as Emacs's.
 with-current-buffer
 save-excursion

 ;; Elements of a subtree by role or local name, in one query (runtime/api.rkt). Each is
 ;; read with element-id, element-tag, element-role, element-start (where its text starts
 ;; in the buffer, or #f) and element-attribute.
 elements-by-role
 elements-by-tag
 element-id
 element-tag
 element-role
 element-start
 element-attributes
 element-attribute

 ;; Buffers of the core (runtime/api.rkt).
 command-buffer
 create-buffer
 buffer-list
 buffer-name
 switch-to-buffer
 kill-buffer

 ;; Processes (runtime/api.rkt, protocol version 4), with Emacs's names (decision 0059).
 start-process
 (rename-out [api:process-send process-send-string]
             [api:process-close-input process-send-eof]
             [api:process-kill kill-process])

 ;; Definitions and control flow. `define` takes a docstring after the value, as `defvar`
 ;; does: (define my-width 80 "How wide."). The conditionals take #f and '() as false
 ;; (decision 0132).
 (rename-out [control-define define]
             [control-if if]
             [control-when when]
             [control-unless unless]
             [control-cond cond]
             [control-and and]
             [control-or or]
             [control-not not]
             [control-not null]
             [control-filter filter])
 nil t while
 lambda λ let let* letrec else begin set!
 quote quasiquote unquote unquote-splicing
 (rename-out [emacs-error error])
 user-error void

 ;; Equality.
 equal? eq?

 ;; Arithmetic: Racket's, and Emacs's `/` (integers truncate), `%`, `mod`, `1+`, `1-` and
 ;; `floor`, `ceiling`, `round`, `truncate` answering integers (decision 0139).
 + - * quotient remainder modulo = < <= > >= min max abs add1 sub1
 zero? positive? negative? even? odd? number? integer?
 (rename-out [lib:/ /] [lib:% %] [lib:mod mod] [lib:1+ 1+] [lib:1- 1-]
             [lib:floor floor] [lib:ceiling ceiling] [lib:round round] [lib:truncate truncate]
             [lib:float float] [lib:expt expt] [lib:sqrt sqrt] [lib:exp exp] [lib:log log]
             [lib:random random] [lib:natnump natnump] [lib:cl-plusp cl-plusp]
             [lib:cl-minusp cl-minusp] [lib:cl-evenp cl-evenp] [lib:cl-oddp cl-oddp])

 ;; Strings and characters. `format` is Emacs's (decision 0131): %s, %S, %d, %c, %x, %o,
 ;; %f, %%.
 string? string-length string-ref substring string-append string
 string=? string<? string-upcase string-downcase string-titlecase
 string-trim string-split string-join string-prefix? string-suffix?
 string->number number->string string->list list->string
 (rename-out [emacs-format format])
 char? char=? char-upcase char-downcase
 char-alphabetic? char-numeric? char-whitespace? char-upper-case? char-lower-case?
 (rename-out [lib:concat concat] [lib:substring-no-properties substring-no-properties]
             [lib:split-string split-string] [lib:string-to-number string-to-number]
             [lib:number-to-string number-to-string] [lib:upcase upcase]
             [lib:downcase downcase] [lib:capitalize capitalize]
             [lib:string-empty-p string-empty-p] [lib:string-blank-p string-blank-p]
             [lib:string-trim-left string-trim-left] [lib:string-trim-right string-trim-right]
             [lib:regexp-quote regexp-quote])

 ;; Lists, vectors and sequences: `length`, `reverse`, `sort` and `elt` take lists, vectors
 ;; and strings, as Emacs's.
 list cons car cdr first second third rest last null? pair? list? append
 list-ref member assoc map for-each foldl apply
 (rename-out [lib:length length] [lib:reverse reverse] [lib:sort sort] [lib:elt elt]
             [lib:nth nth] [lib:nthcdr nthcdr] [lib:number-sequence number-sequence]
             [lib:vector vector] [lib:make-vector make-vector] [lib:vectorp vectorp]
             [lib:aref aref] [lib:aset aset] [lib:vconcat vconcat]
             [lib:seq-filter seq-filter] [lib:seq-remove seq-remove] [lib:seq-map seq-map]
             [lib:seq-mapn seq-mapn] [lib:seq-reduce seq-reduce] [lib:seq-find seq-find]
             [lib:seq-some seq-some] [lib:seq-every-p seq-every-p] [lib:seq-uniq seq-uniq]
             [lib:seq-take seq-take] [lib:seq-drop seq-drop]
             [lib:seq-contains-p seq-contains-p] [lib:seq-position seq-position]
             [lib:seq-elt seq-elt] [lib:seq-length seq-length] [lib:seq-empty-p seq-empty-p]
             [lib:seq-count seq-count])
 ;; Racket's `match` for taking data apart (Emacs's pcase has another syntax).
 match

 ;; Hash tables, Emacs's: (make-hash-table :test 'equal).
 (rename-out [lib:make-hash-table make-hash-table] [lib:gethash gethash] [lib:puthash puthash]
             [lib:remhash remhash] [lib:clrhash clrhash] [lib:maphash maphash]
             [lib:hash-table-count hash-table-count] [lib:hash-table-p hash-table-p]
             [lib:hash-table-keys hash-table-keys] [lib:hash-table-values hash-table-values])

 ;; Regular expressions, Emacs's syntax, and the match data (decision 0139): the buffer's
 ;; searched by the core, strings here.
 re-search-forward re-search-backward search-forward search-backward
 looking-at looking-at-p looking-back
 string-match string-match-p replace-regexp-in-string
 (rename-out [lib:match-beginning match-beginning] [lib:match-end match-end]
             [lib:match-data match-data])
 match-string replace-match

 ;; Lines, Emacs's.
 forward-line line-beginning-position line-end-position beginning-of-line end-of-line
 line-number-at-pos count-lines bolp eolp bobp eobp

 ;; Text properties and overlays (decision 0139).
 put-text-property remove-text-properties add-face-text-property defface
 make-overlay move-overlay overlay-put overlay-get delete-overlay overlay-start
 overlay-end overlayp

 ;; Files, through the runtime's guard, and file names; the environment.
 file-exists-p file-directory-p file-regular-p file-readable-p directory-files
 insert-file-contents with-temp-buffer buffer-string getenv
 ;; The network, through the core under the package's grants (protocol 24).
 fetch-url
 (rename-out [lib:expand-file-name expand-file-name]
             [lib:file-name-directory file-name-directory]
             [lib:file-name-nondirectory file-name-nondirectory]
             [lib:file-name-extension file-name-extension]
             [lib:file-name-sans-extension file-name-sans-extension]
             [lib:file-name-as-directory file-name-as-directory]
             [lib:directory-file-name directory-file-name]
             [lib:file-name-absolute-p file-name-absolute-p]
             [lib:abbreviate-file-name abbreviate-file-name]
             [lib:file-remote-p file-remote-p]
             [lib:file-local-name file-local-name])

 ;; Timers, Emacs's: run by the core as a hook's run (decision 0139).
 run-with-timer run-with-idle-timer cancel-timer timerp

 ;; Builds, location lists and a document's files (decision 0191): the core's process
 ;; buffers (S3), its next-error over a package's list (S4) and a buffer's file-local
 ;; variables, with Emacs's names; each holds a guarded package to its own.
 compilation-start compilation-kill compilation-show compilation-output
 next-error-set-locations next-error-clear-locations next-error-locations-p
 next-error-next-location next-error-goto-location next-error-list-buffer
 file-local-variables-alist buffer-file-name buffer-modified-p get-file-buffer
 find-file-noselect file-truename project-current project-root executable-find
 trusted-or-ask display-buffer pop-to-buffer pdf-sync-forward
 string-search plist-get)

;; ---------------------------------------------------------------------------------------------
;; What is false (decision 0132)
;;
;; As in Emacs, false is `nil`, which is also the empty list: here `#f` and `'()`. Every
;; conditional of the language takes both as false and anything else as true; `nil` is
;; `'()` and `t` is `#t`. The functions the language provides answer #f for nil where Emacs
;; answers nil as false (`char-after` at the end), and `'()` where it answers a list.

(define nil '())
(define t #t)

(define-syntax-rule (true? e) (let ([v e]) (and v (not (null? v)))))

;; (if COND THEN ELSE ...): Emacs's, ELSE a body; without one, nil.
(define-syntax control-if
  (syntax-rules ()
    [(_ c then) (if (true? c) then nil)]
    [(_ c then else ...) (if (true? c) then (let () else ...))]))

(define-syntax-rule (control-when c body ...) (if (true? c) (let () body ...) nil))
(define-syntax-rule (control-unless c body ...) (if (true? c) nil (let () body ...)))

;; (cond [TEST BODY ...] ... [else BODY ...]): a clause of only TEST gives TEST's value, and
;; `=>` hands it to a function, as Racket's.
(define-syntax (control-cond stx)
  (syntax-case stx (else =>)
    [(_) #'nil]
    [(_ [else body ...]) #'(let () body ...)]
    [(_ [test => f] clause ...) #'(let ([v test]) (if (true? v) (f v) (control-cond clause ...)))]
    [(_ [test] clause ...) #'(let ([v test]) (if (true? v) v (control-cond clause ...)))]
    [(_ [test body ...] clause ...) #'(if (true? test) (let () body ...) (control-cond clause ...))]))

(define-syntax control-and
  (syntax-rules ()
    [(_) #t]
    [(_ e) e]
    [(_ e rest ...) (let ([v e]) (if (true? v) (control-and rest ...) v))]))

(define-syntax control-or
  (syntax-rules ()
    [(_) nil]
    [(_ e) e]
    [(_ e rest ...) (let ([v e]) (if (true? v) v (control-or rest ...)))]))

;; `not`, and Emacs's `null`: #t for #f and '().
(define (control-not v) (not (true? v)))

;; (while COND BODY ...): Emacs's loop; its value is nil.
(define-syntax-rule (while c body ...)
  (let loop () (when (true? c) body ... (loop)) nil))

;; `filter` keeps the items PRED says true of, false being #f and '().
(define (control-filter pred lst) (filter (lambda (x) (true? (pred x))) lst))

;; (error "Bad %s" x) and (user-error "Bad %s" x), Emacs's: signal an error whose message
;; is Emacs's `format` of the arguments. `user-error` is a mistake of the user's, not a bug:
;; its condition is `user-error`, a child of `error`, so a handler can tell it apart.
(define (emacs-error fmt . args)
  (raise (exn:fail:user (apply emacs-format (error-format 'error fmt) args)
                        (current-continuation-marks))))
(define (user-error fmt . args)
  (signal-condition 'user-error (apply emacs-format (error-format 'user-error fmt) args)))
(define (error-format who fmt)
  (unless (string? fmt) (raise-argument-error who "a format string" fmt))
  fmt)

;; ---------------------------------------------------------------------------------------------
;; Names of the export registry (decision 0184)
;;
;; A name in call position that nothing here binds is a function of the registry, called
;; through the runtime when the call runs: one this runtime defines, an approved Elisp
;; library's, a native package's or another runtime's (docs/design/package-model.md §2.3).
;; As in Emacs, a name that is none of these is an error when the call runs, not when the
;; file is read; the error says the name is unbound.

(define-for-syntax (registry-name? id)
  (and (identifier? id)
       (not (identifier-binding id))
       (not (regexp-match? #rx"^:" (symbol->string (syntax-e id))))))

(define (unbound-function name)
  (raise (make-exn:fail:contract:variable
          (format "~a: unbound identifier; undefined here and no function of the registry" name)
          (current-continuation-marks)
          name)))

;; Call the registry's function `name` with `args` (`vr` names the module, for evaluated
;; text whose namespace may define it).
(define (registry-call name vr . args)
  (define f (namespace-value name vr))
  (cond
    [(procedure? f) (apply f args)]
    [else
     (define text (symbol->string name))
     (with-handlers ([(lambda (e) (and (exn:fail:edom? e)
                                       (equal? (exn:fail:edom-kind e) "unknown-function")
                                       (regexp-match? (regexp-quote text) (exn-message e))))
                      (lambda (_) (unbound-function name))])
       (api:call-function text args))]))

;; (funcall f arg ...): call `f` with the arguments, as Emacs's funcall: a procedure, or a
;; function of the registry named by a symbol or a string.
(define (funcall f . args)
  (cond
    [(procedure? f) (apply f args)]
    [(or (symbol? f) (string? f))
     (define name (if (symbol? f) f (string->symbol f)))
     (apply registry-call name (#%variable-reference) args)]
    [else (raise-argument-error 'funcall "a procedure or a function's name" f)]))

;; ---------------------------------------------------------------------------------------------
;; Modes as functions and variables (decision 0134)
;;
;; In Emacs a minor mode's name is a function, (auto-fill-mode 1), and a variable, whether
;; it is on. A mode this file defines is bound so (`mode-reference`, below); any other name
;; ending in `-mode` that nothing binds, a mode of the core, a package or another file,
;; is made so by `#%app` and `#%top`: called, it runs the mode, read, it says whether the
;; mode is on in the current buffer. Every other unbound name is an error, as in Racket.

(define-for-syntax (mode-name? id)
  (and (identifier? id)
       (not (identifier-binding id))
       (regexp-match? #rx".-mode$" (symbol->string (syntax-e id)))))

(define-syntax (control-app stx)
  (syntax-case stx ()
    [(_ f arg ...)
     (mode-name? #'f)
     #'(mode-call 'f (#%variable-reference) arg ...)]
    [(_ f arg ...)
     (registry-name? #'f)
     #'(registry-call 'f (#%variable-reference) arg ...)]
    [(_ f arg ...) #'(#%app f arg ...)]))

(define-syntax (control-top stx)
  (syntax-case stx ()
    ;; Emacs's keywords, `:test`, evaluate to themselves.
    [(_ . id)
     (regexp-match? #rx"^:." (symbol->string (syntax-e #'id)))
     #''id]
    [(_ . id)
     (mode-name? #'id)
     #'(mode-variable 'id (#%variable-reference))]
    [(_ . id) #'(#%top . id)]))

;; In evaluated text (M-:, eval-buffer) a name may be a function or a variable that text
;; defined before, which the namespace holds.
(define (namespace-value name vr)
  (and (not (variable-reference->module-source vr))
       (namespace-variable-value name #t (lambda () #f) (variable-reference->namespace vr))))

(define (mode-call name vr . args)
  (define f (namespace-value name vr))
  (cond
    [(procedure? f) (apply f args)]
    [(and (pair? args) (pair? (cdr args)))
     (raise-arguments-error name "a mode takes one argument" "given" args)]
    [else (mode-run name (if (null? args) 1 (car args)))]))

(define (mode-variable name vr)
  (or (namespace-value name vr) (mode-on? name)))

;; ---------------------------------------------------------------------------------------------
;; Source locations

;; `source-file-string` comes from runtime/source-path, shared with the other front ends.

;; ---------------------------------------------------------------------------------------------
;; Commands

;; What `define-command` binds its name to: callable like a function of no arguments, and
;; accepted wherever a command is expected (`keymap-set`, `run-command`).
(struct control-command (name proc)
  #:property prop:procedure (struct-field-index proc)
  #:property prop:custom-write
  (lambda (c port mode) (fprintf port "#<command ~a>" (control-command-name c))))

(define (command? v) (control-command? v))

(define (command-name c)
  (unless (control-command? c) (raise-argument-error 'command-name "command?" c))
  (control-command-name c))

;; Errors raised by a command's body reach the core with kind "control-error", unless they
;; already carry a kind (for example an error reply from the core).
(define ((reporting-control-errors proc))
  (with-handlers ([(lambda (e) (and (exn:fail? e) (not (exn:fail:edom? e))))
                   (lambda (e)
                     (raise (exn:fail:edom (exn-message e)
                                            (exn-continuation-marks e)
                                            "control-error")))])
    (proc)))

(define (make-command name effect doc module-source expansion-source line proc
                      [arity 0] [reader #f])
  (define file
    (cond
      [(path? module-source) (source-file-string module-source)]
      ;; A form evaluated from a buffer that visits no file names the buffer.
      [(and (string? expansion-source) (absolute-path? expansion-source))
       (source-file-string (string->path expansion-source))]
      [(string? expansion-source) expansion-source]
      [else (format "~a" (or module-source "unknown"))]))
  (define c (control-command name proc))
  ;; Run from a key with no arguments, a command that takes some reads them (#:interactive);
  ;; given arguments, it takes them as they are.
  (define (run)
    (define given (current-invoke-args))
    (define args
      (cond
        [(zero? arity) '()]
        [(and (null? given) reader) (reader)]
        [else given]))
    (unless (and (list? args) (= (length args) arity))
      (raise-arguments-error (string->symbol name)
                             (format "takes ~a argument~a~a" arity (if (= arity 1) "" "s")
                                     (if reader "" ", and has no #:interactive to read them"))
                             "given" args))
    (apply proc args))
  (register-command! name effect doc file line (reporting-control-errors run))
  c)

;; (define-command name [#:effect class] ["docstring"] body ...+)
;; (define-command (name arg ...) [#:effect class] [#:interactive SPEC] ["docstring"] body ...+)
;;
;; Defines `name` as a command and registers it with the runtime under the same name. The
;; effect class is one of pure, local, reversible, external (unquoted) and defaults to
;; reversible. A string literal before the rest of the body is the docstring. The definition's
;; file and line are recorded for `describe-key`.
;;
;; A command with arguments (decision 0075) takes them as Emacs's commands do: given by the
;; caller (`run-command` with arguments, a prompt's answer), or, when it is run with none
;; (from a key, M-x), read as #:interactive says, as Emacs's `interactive`. SPEC is a string
;; of Emacs's codes, one argument a line ("sName: \nnCount: "), or an expression whose value
;; is the list of arguments, as (interactive (list ...)). The codes:
;;   s   a string, read with the prompt that follows       (read-string)
;;   n   a number, read with the prompt that follows       (read-number)
;;   b   the name of a buffer that exists                  (completing-read)
;;   B   the name of a buffer, existing or not
;;   p   the prefix argument as a number, 1 without one    (prefix-numeric-value)
;;   P   the raw prefix argument, an integer or #f         (prefix-arg)
;;   N   the prefix argument as a number, else one read    (read-number)
;;   f   an existing file's name, absolute                 (read-file-name, MUSTMATCH)
;;   F   any file's name, absolute                         (read-file-name)
;;   D   an existing directory's name                      (read-directory-name)
;;   c   a character                                       (read-char)
;;   r   the region: two arguments, its beginning and end  (region-beginning, region-end)
;;   d   point, a number                                   (point)
;;   i   nothing: #f
(define-syntax (define-command stx)
  (syntax-parse stx
    [(_ (~or* name:id (name:id param:id ...))
        (~alt (~optional (~seq #:effect effect:id))
              (~optional (~seq #:interactive spec:expr)))
        ...
        first-form rest-form ...)
     (define effect-sym (if (attribute effect) (syntax-e #'effect) 'reversible))
     (unless (memq effect-sym '(pure local reversible external))
       (raise-syntax-error #f
                           "effect class must be one of pure, local, reversible, external"
                           stx
                           #'effect))
     (define params (or (attribute param) '()))
     (when (and (attribute spec) (not (attribute param)))
       (raise-syntax-error #f "#:interactive reads the arguments of a command that takes some: (define-command (NAME ARG ...) ...)" stx #'spec))
     (define doc? (and (string? (syntax-e #'first-form)) (pair? (syntax-e #'(rest-form ...)))))
     (define source (syntax-source stx))
     (with-syntax ([name-string (symbol->string (syntax-e #'name))]
                   [effect-datum effect-sym]
                   [doc (if doc? #'first-form #'"")]
                   [(body ...) (if doc? #'(rest-form ...) #'(first-form rest-form ...))]
                   [(p ...) params]
                   [arity (length params)]
                   [reader (cond
                             [(not (attribute spec)) #'#f]
                             [(string? (syntax-e #'spec)) #'(lambda () (interactive-args 'name spec))]
                             [else #'(lambda () spec)])]
                   [expansion-source (cond [(path? source) (path->string source)]
                                           [(string? source) source]
                                           [else #f])]
                   [line (or (syntax-line stx) 1)])
       #'(define name
           (make-command 'name-string
                         'effect-datum
                         'doc
                         (variable-reference->module-source (#%variable-reference))
                         'expansion-source
                         'line
                         (lambda (p ...) body ...)
                         arity
                         reader)))]))

;; (define-function (name arg ...) [#:effect class] ["docstring"] body ...+)
;;
;; Define `name` as a function here, as `define` does, and as a function of the export
;; registry (protocol 26, decision 0184), which any language calls by name: Rust's
;; `ed.call("name", ...)`, another runtime's `(name ...)`, Elisp's `(funcall 'name ...)`.
;; Its calls from elsewhere run here, as this file's package, held to the caller's chain;
;; another principal than the package needs a `function` grant. The effect class says what
;; it does (default reversible): code of a weaker class does not call it. Its arguments and
;; value cross as protocol values (integers, strings, booleans, lists).
(define-syntax (define-function stx)
  (syntax-parse stx
    [(_ (name:id param:id ...)
        (~optional (~seq #:effect effect:id))
        first-form rest-form ...)
     (define effect-sym (if (attribute effect) (syntax-e #'effect) 'reversible))
     (unless (memq effect-sym '(pure local reversible external))
       (raise-syntax-error #f
                           "effect class must be one of pure, local, reversible, external"
                           stx
                           #'effect))
     (define doc? (and (string? (syntax-e #'first-form)) (pair? (syntax-e #'(rest-form ...)))))
     (define source (syntax-source stx))
     ;; Emacs's &optional (nil when not given) and &rest in the parameters (decision 0191).
     (define-values (required optional rest)
       (let loop ([ps (syntax->list #'(param ...))] [req '()] [opt '()] [mode 'req])
         (cond
           [(null? ps) (values (reverse req) (reverse opt) #f)]
           [(eq? (syntax-e (car ps)) '&optional)
            (if (eq? mode 'req) (loop (cdr ps) req opt 'opt)
                (raise-syntax-error #f "&optional comes once, before &rest" stx (car ps)))]
           [(eq? (syntax-e (car ps)) '&rest)
            (unless (and (pair? (cdr ps)) (null? (cddr ps))
                         (not (memq (syntax-e (cadr ps)) '(&optional &rest))))
              (raise-syntax-error #f "&rest is followed by one name, the last" stx (car ps)))
            (values (reverse req) (reverse opt) (cadr ps))]
           [(eq? mode 'opt) (loop (cdr ps) req (cons (car ps) opt) mode)]
           [else (loop (cdr ps) (cons (car ps) req) opt mode)])))
     (with-syntax ([formals
                    (let ([fixed (append required
                                         (map (lambda (o) #`[#,o '()]) optional))])
                      (if rest (datum->syntax stx (append fixed rest)) (datum->syntax stx fixed)))]
                   [name-string (symbol->string (syntax-e #'name))]
                   [effect-datum effect-sym]
                   [doc (if doc? #'first-form #'"")]
                   [(body ...) (if doc? #'(rest-form ...) #'(first-form rest-form ...))]
                   [expansion-source (cond [(path? source) (path->string source)]
                                           [(string? source) source]
                                           [else #f])]
                   [line (or (syntax-line stx) 1)])
       #'(define name
           (make-function 'name-string
                          'effect-datum
                          'doc
                          (variable-reference->module-source (#%variable-reference))
                          'expansion-source
                          'line
                          (lambda formals body ...))))]))

(define (make-function name effect doc module-source expansion-source line proc)
  (define file
    (cond
      [(path? module-source) (source-file-string module-source)]
      [(and (string? expansion-source) (absolute-path? expansion-source))
       (source-file-string (string->path expansion-source))]
      [(string? expansion-source) expansion-source]
      [else (format "~a" (or module-source "unknown"))]))
  ;; Its errors reach the caller with kind "control-error", as a command's do.
  (define (run . args)
    (with-handlers ([(lambda (e) (and (exn:fail? e) (not (exn:fail:edom? e))))
                     (lambda (e)
                       (raise (exn:fail:edom (exn-message e)
                                             (exn-continuation-marks e)
                                             "control-error")))])
      (apply proc args)))
  (api:register-function! name doc file line effect run)
  ;; A direct call here runs this runtime's advice on it by its package and the owner
  ;; (decision 0185); calls from elsewhere run the advice the core names.
  (api:registry-advisable name proc))

;; (define-hook NAME ["docstring"] [#:args (ARG ...)] [#:owner-only? B])
;;
;; Define hook NAME of the export registry (protocol 28, decision 0186), owned by this file's
;; package: describe-variable lists it, any language adds functions to it (`add-hook`), and
;; this package runs it (`run-hooks`, `run-hook-with-args`). ARG ... name what a run
;; carries, in order. With #:owner-only? #t only the owner's code hears it: no guarded
;; package's function is added to it, granted or not.
(define-syntax (define-hook stx)
  (syntax-parse stx
    [(_ name:id
        (~optional doc:str)
        (~alt (~optional (~seq #:args (arg:id ...)))
              (~optional (~seq #:owner-only? owner-only:expr)))
        ...)
     (with-syntax ([name-string (symbol->string (syntax-e #'name))]
                   [doc-string (if (attribute doc) #'doc #'"")]
                   [(arg-string ...) (map (lambda (a) (symbol->string (syntax-e a)))
                                          (or (attribute arg) '()))]
                   [owner-only? (if (attribute owner-only) #'owner-only #'#f)])
       #'(define-hook! 'name-string doc-string '(arg-string ...)
                           #:owner-only? owner-only?))]))

;; (run-hooks HOOK ...): run each hook's functions with no arguments, Emacs's.
(define (run-hooks . hooks)
  (for ([h (in-list hooks)]) (api:run-hook-with-args h))
  (void))

;; (run-hook-with-args HOOK ARG ...), Emacs's.
(define (run-hook-with-args hook . args)
  (apply api:run-hook-with-args hook args))

;; (provide-service SERVICE FUNCTION): FUNCTION, a function this file's package defined with
;; define-function, answers SERVICE when the core asks it (only `annotate` so far): called
;; with the prompt's category and the candidate, it returns a string or #f.
(define (provide-service service function)
  (api:provide-service service function))

;; (service-set SERVICE BUFFER VALUE): push VALUE as this package's answer of SERVICE for
;; BUFFER (#f for a service of no buffer); nil ('()) takes it back.
(define (service-set service buffer value)
  (api:service-set service buffer value))

;; The arguments an Emacs `interactive` string reads, one code a line (decisions 0075, 0095).
;; A spec may start with Emacs's `*`, `@` and `^`, which change nothing here: a read-only
;; buffer refuses the edit anyway, a key acts on the selected window's buffer, and edom has
;; no shift selection.
(define (interactive-args who spec)
  (define codes (regexp-replace #rx"^[*@^]+" spec ""))
  (apply
   append
   (for/list ([line (in-list (string-split codes "\n" #:trim? #f))]
              #:unless (equal? line ""))
     (define code (string-ref line 0))
     (define prompt (substring line 1))
     (case code
       [(#\s) (list (read-string prompt))]
       [(#\n) (list (read-number prompt))]
       [(#\N) (list (if (prefix-arg) (prefix-numeric-value) (read-number prompt)))]
       [(#\b #\B)
        (list (completing-read prompt (map cdr (buffer-list)) #f (char=? code #\b)
                               #:category 'buffer))]
       [(#\f) (list (read-file-name prompt #f #f #t))]
       [(#\F) (list (read-file-name prompt))]
       [(#\D) (list (read-directory-name prompt #f #f #t))]
       [(#\c) (list (read-char prompt))]
       [(#\r) (list (region-beginning) (region-end))]
       [(#\d) (list (point))]
       [(#\i) (list #f)]
       [(#\p) (list (prefix-numeric-value))]
       [(#\P) (list (prefix-arg))]
       [else (raise-arguments-error
              who
              "an interactive code is s (string), n or N (number), b or B (buffer), f or F (file), D (directory), c (character), r (region), d (point), i (nothing), p or P (prefix argument)"
              "code" (string code))]))))

;; (define-package name [#:version "1.0"] [#:description "..."] [#:depends (pkg ...)]
;;                 [#:powers (POWER ...)] [#:exports (#:commands (NAME ...) #:modes (NAME ...))])
;;
;; Declare the file being loaded as a package (protocol 9, decision 0050): `list-packages`
;; and `(packages)` show it beside the native ones, and `package-disable` takes its
;; commands, and the keys bound to them, away until `package-enable`. Its commands are those
;; the file defines. It belongs in the file loaded as a package (a `--package` file, or an
;; init file), not in a file that one requires. `#:depends` names packages, native or Lisp,
;; that must be enabled for it to be (decision 0043). A file that declares nothing is not a
;; package of the registry: the owner's init files are not, unless they say so.
;;
;; For use-package (decision 0083) an entry of `#:depends` may say more: `(bar "1.2")` needs
;; bar 1.2 or later, and `(bar "1.2" #:source "github:x/bar" #:pin "v1.2")` says where to
;; fetch it when the owner's init does not declare it. edom reads these from the file as
;; text, before any of it runs; the version and #:depends must be literal, as here.
(define-syntax (define-package stx)
  (define (dep-name d)
    (syntax-parse d
      [n:id (symbol->string (syntax-e #'n))]
      [(n:id (~optional v:str) (~alt (~optional (~seq #:source s:str))
                                     (~optional (~seq #:pin p:str)))
             ...)
       (symbol->string (syntax-e #'n))]
      [_ (raise-syntax-error #f "a dependency is NAME, or (NAME \"VERSION\" [#:source \"...\"] [#:pin \"...\"])" stx d)]))
  (syntax-parse stx
    [(_ name:id (~alt (~optional (~seq #:version version:expr))
                      (~optional (~seq #:description description:expr))
                      (~optional (~seq #:depends (dep ...)))
                      ;; What it asks for and what loads it (decision 0187): read by the
                      ;; core from the file as text before any of it runs, so only their
                      ;; shape is checked here.
                      (~optional (~seq #:powers ((~or* power-word:id (power-kind:id power-arg ...)) ...)))
                      (~optional (~seq #:exports ((~seq export-key:keyword (export-name:id ...)) ...)))
                      ;; The Emacs features it stands in for, the upstream settings each
                      ;; maps onto its own (design §8.7, decision 0191) and the upstream
                      ;; functions it defines (decision 0197): read as text too.
                      (~optional (~seq #:provides ((~or* feature:id
                                                         (feature-name:id
                                                          (~alt (~optional (~seq #:settings ((upstream:id own:id) ...)))
                                                                (~optional (~seq #:functions (function-name:id ...))))
                                                          ...))
                                                   ...))))
        ...)
     #`(declare-package #,(symbol->string (syntax-e #'name))
                        #,(if (attribute version) #'version #'"0")
                        #,(if (attribute description) #'description #'"")
                        '#,(map dep-name (or (attribute dep) '()))
                        (variable-reference->module-source (#%variable-reference)))]))

(define (declare-package name version description depends module-source)
  (unless (string? version) (raise-argument-error 'define-package "string?" version))
  (unless (string? description) (raise-argument-error 'define-package "string?" description))
  (define own (and (path? module-source) (source-file-string module-source)))
  (define loaded (current-package))
  ;; A package of use-package's store is the name it was declared as (decision 0065), and
  ;; any of its files may declare it.
  (define stored (and (path? module-source) (store-package-name module-source)))
  (when (and loaded own (not (equal? loaded own)) (not (equal? stored loaded)))
    (raise-user-error 'define-package
                      "~a: define-package belongs in the file loaded as the package (~a), not in a file it requires"
                      own loaded))
  (define source (or loaded own))
  (unless source
    (raise-user-error 'define-package "~a: not in a file loaded as a package" name))
  (hash-set! package-of-source source (if (and stored (equal? stored loaded)) loaded name))
  (register-package! name 'lisp version description depends source))

;; The package each file declared, by the loader's name for it: its settings are
;; `PACKAGE-NAME` (decisions 0055, 0133).
(define package-of-source (make-hash))

;; (run-command command arg ... [#:prefix-arg n] [#:buffer id])
;;
;; Run a command of the core by name (a string or a symbol), or a command defined with
;; `define-command`, with the
;; given arguments, through the core: its effect class is checked against this command's,
;; its edits join this command's undo step, and it runs to its end before this returns (a
;; command that prompts returns with its prompt open; the result is then #t). Calling a
;; command defined in this language as a function, `(other-command)`, runs its body here
;; instead, as part of this command and with this command's context; `run-command` runs it
;; as the core would from a key.
(define (run-command command #:prefix-arg [prefix-arg #f] #:buffer [buffer #f] . args)
  (apply api:run-command (command-ref-name 'run-command command)
         #:prefix-arg prefix-arg #:buffer buffer args))

;; ---------------------------------------------------------------------------------------------
;; The module: each top-level form notes its file and line before it runs, so that an error
;; in an init file is said with its line even when Racket gives none (decision 0035).

;; A top-level `(define NAME EXPR)` is also noted as a variable, for describe-variable
;; (runtime/variables.rkt, decision 0040).
(define-syntax (control-module-begin stx)
  (syntax-case stx ()
    [(_ form ...)
     ;; Plain: a top-level expression's value is not printed (a `message` in an init file
     ;; says its line, and its value goes nowhere, as in Emacs).
     #`(#%plain-module-begin
        #,@(for/list ([f (in-list (syntax->list #'(form ...)))])
             (define src (syntax-source f))
             (define file (cond [(path? src) (path->string src)]
                                [(string? src) src]
                                [else #f]))
             (define-values (name doc) (defined-variable f))
             (cond
               [(and file (syntax-line f) name)
                (quasisyntax/loc f
                  (begin (note-form! #,file #,(syntax-line f))
                         #,f
                         (note-variable! #,(symbol->string (syntax-e name)) #,file
                                         #,(syntax-line f) (current-package)
                                         (lambda () #,name)
                                         #,doc)))]
               [(and file (syntax-line f))
                (quasisyntax/loc f (begin (note-form! #,file #,(syntax-line f)) #,f))]
               [else f]))
        ;; Loaded: what runs later (a command, a hook) is at no form of this file's top
        ;; level (decision 0126).
        (forget-noted-form!))]))

;; The name `(define NAME EXPR ["doc"])` defines and its docstring (or #f), or #f for any
;; other form (a function's `define` included).
(define-for-syntax (defined-variable f)
  (syntax-case f ()
    [(head name expr)
     (and (identifier? #'head) (identifier? #'name) (free-identifier=? #'head #'control-define))
     (values #'name #f)]
    [(head name expr doc)
     (and (identifier? #'head) (identifier? #'name) (free-identifier=? #'head #'control-define)
          (string? (syntax-e #'doc)))
     (values #'name (syntax-e #'doc))]
    [_ (values #f #f)]))

;; (define NAME EXPR "doc"): a variable with a docstring, which describe-variable shows (as
;; Emacs's `defvar`). Every other `define` is Racket's: `(define (f) "str")` is a function
;; whose body is the string.
;;
;; A function defined at the top of a file, `(define (f x) ...)`, can be advised
;; (`advice-add`, decision 0060): calls to it, from anywhere, run the advice on `f` around it.
;; One whose formals have keywords, and every inner definition, is Racket's as it is.
(define-syntax (control-define stx)
  (syntax-case stx ()
    [(_ name expr doc)
     (and (identifier? #'name) (string? (syntax-e #'doc)))
     (syntax/loc stx (define name expr))]
    [(_ (name . formals) body ...)
     (and (identifier? #'name)
          (eq? (syntax-local-context) 'module)
          (not (keyword-formals? #'formals)))
     ;; Noted for describe-function (decision 0079): where, its arguments, its docstring
     ;; (a string before the rest of the body, as Emacs's).
     (let* ([src (syntax-source stx)]
            [file (cond [(path? src) (path->string src)] [(string? src) src] [else #f])]
            [forms (syntax->list #'(body ...))]
            [doc (and (pair? forms) (pair? (cdr forms)) (string? (syntax-e (car forms)))
                      (syntax-e (car forms)))])
       (with-syntax ([file file]
                     [line (or (syntax-line stx) 1)]
                     [arglist (arglist-string (syntax->datum #'formals))]
                     [doc doc])
         (if (syntax-e #'file)
             (syntax/loc stx
               (begin
                 (define name (make-advisable 'name (lambda formals body ...)))
                 (note-function! (symbol->string 'name) (source-or-name file) line
                                 (current-package) arglist doc)))
             (syntax/loc stx (define name (make-advisable 'name (lambda formals body ...)))))))]
    [(_ . rest) (syntax/loc stx (define . rest))]))

(define-for-syntax (arglist-string formals)
  (let loop ([f formals] [out '()])
    (cond
      [(null? f) (string-join (reverse out) " ")]
      [(pair? f)
       (loop (cdr f)
             (cons (if (pair? (car f)) (format "[~a]" (caar f)) (format "~a" (car f))) out))]
      [else (string-join (reverse (cons (format ". ~a" f) out)) " ")])))

(define (source-or-name file)
  (with-handlers ([exn:fail? (lambda (e) file)]) (source-file-string file)))

(define-for-syntax (keyword-formals? formals)
  (let loop ([f (syntax-e formals)])
    (cond
      [(pair? f) (or (keyword? (syntax-e (car f))) (loop (let ([d (cdr f)]) (if (syntax? d) (syntax-e d) d))))]
      [else #f])))

;; ---------------------------------------------------------------------------------------------
;; Advice (protocol 13, decision 0060)

;; (advice-add NAME HOW FUNCTION [PROPS]): Emacs's. NAME is a function defined at the top of
;; a file of this Lisp, or a command (a symbol, a string or a command value), native or Lisp,
;; which need not exist yet. HOW is one of Emacs's combinators, written as Emacs writes it:
;; :around, :before, :after, :override, :before-while, :before-until, :after-while,
;; :after-until, :filter-args, :filter-return (decision 0077). PROPS is an association list:
;; '((depth . -100)) runs it outermost, '((depth . 100)) innermost, 0 by default; of one
;; depth the newest advice is outermost; '((name . my-advice)) names it, for advice-remove.
;; On a command the core runs the advice around every run of it (from a key, M-x, a prompt
;; or run-command), held to the command's effect class, as one undo step with it;
;; describe-function lists it. The advice belongs to this file: disabling its package turns
;; it off, and reload-init drops it.
;; The core keeps it with where it was added, for describe-function (decision 0185).
(define-syntax (advice-add stx)
  (define source
    (let ([file (syntax-source stx)] [line (syntax-line stx)])
      (and (or (path? file) (string? file)) line (format "~a:~a" file line))))
  (syntax-case stx ()
    [(_ name how function)
     #`(api:advice-add (advice-target 'advice-add name) #,(advice-how-syntax #'how) function
                       #:source #,source)]
    [(_ name how function props)
     #`(api:advice-add (advice-target 'advice-add name) #,(advice-how-syntax #'how) function
                       props #:source #,source)]))

;; (advice-remove NAME FUNCTION): take FUNCTION's advice off NAME (FUNCTION may be the name
;; PROPS gave it); whether it was on.
(define (advice-remove name function)
  (api:advice-remove (advice-target 'advice-remove name) function))

;; (advice-member-p FUNCTION NAME): whether FUNCTION advises NAME.
(define (advice-member-p function name)
  (api:advice-member-p function (advice-target 'advice-member-p name)))

;; (advice-mapc F NAME): (F FUNCTION PROPS) for each piece of advice on NAME, outermost
;; first.
(define (advice-mapc f name)
  (api:advice-mapc f (advice-target 'advice-mapc name)))

(define-for-syntax (advice-how-syntax how)
  (syntax-case how (quote)
    [id (and (identifier? #'id) (regexp-match? #rx"^:" (symbol->string (syntax-e #'id))))
        #'(quote id)]
    [_ how]))

(define (advice-target who name)
  (if (procedure? name)
      (if (control-command? name)
          (control-command-name name)
          (raise-argument-error who "a function's or a command's name (a symbol), a string or a command" name))
      (command-ref-name who name)))

;; ---------------------------------------------------------------------------------------------
;; Settings the Lisp defines (protocol 10, decision 0055)

;; (define-setting NAME DEFAULT ["doc"] #:type TYPE [#:local? #t])
;;
;; Declare a typed setting in the core's registry: `setopt` sets it (checked against TYPE,
;; with where it was set recorded), describe-variable and `list-settings` show it, and
;; `reload-init` forgets it when no file defines it any more. Inside a `define-package` its
;; name is PACKAGE-NAME, and disabling the package takes it away until the package is
;; enabled again. TYPE is written as `setopt`'s errors name types: bool, int, number,
;; string, path, size, value, (choice a b ...), (list-of TYPE), (or TYPE ...); without
;; #:type it is taken from DEFAULT (bool, int, string, else value). With #:local? #t a
;; buffer may have its own value (`setq-local`).
;;
;; NAME is then bound in this file to the setting's value, read from the core each time it
;; is used (in a command, the command's buffer's own value if it has one): a changed setting
;; is seen at once. Elsewhere, (symbol-value 'NAME) reads it. `set!` on it is an error:
;; settings are set with `setopt`.
(define-syntax (define-setting stx)
  (syntax-parse stx
    [(_ name:id default (~optional doc:str)
        (~alt (~optional (~seq #:type type))
              (~optional (~seq #:local? local?:expr)))
        ...)
     (define src (syntax-source stx))
     (define file (cond [(path? src) (path->string src)] [(string? src) src] [else "unknown"]))
     (with-syntax ([full (datum->syntax #'name (string->symbol (format "~a-setting-name" (syntax-e #'name))))]
                   [type-datum (if (attribute type) #'(quote type) #'#f)]
                   [doc-string (if (attribute doc) #'doc #'"")]
                   [local-expr (if (attribute local?) #'local? #'#f)]
                   [file file]
                   [line (or (syntax-line stx) 1)])
       #'(begin
           (define full
             (declare-setting! 'name default doc-string type-datum (and local-expr #t)
                               (variable-reference->module-source (#%variable-reference))
                               file line))
           (define-syntax name
             (make-variable-like-transformer #'(read-setting full)))))]))

;; (define-minor-mode NAME "doc" [#:global G] [#:lighter L] [#:keymap K] [#:init-value V]
;;   [#:after-hook FORM] BODY ...), as Emacs's (decisions 0057, 0123). The core makes the
;; command NAME (no argument toggles; from Lisp, (NAME) turns it on, (NAME 0) off), the
;; setting NAME (a buffer's own unless global), the hooks NAME-hook, NAME-on-hook and
;; NAME-off-hook, and the keymap NAME-map with a layer for each evil state
;; (NAME-map/normal, decision 0124).
;;
;; #:keymap is the mode's keymap: a keymap's name (a symbol ending in -map), or Emacs's
;; list of bindings, '(("C-c j" . jot-insert) ...), bound in NAME-map;
;; without it the keymap is NAME-map. #:init-value #t makes a global mode on from the start
;; (not running BODY). #:after-hook FORM runs after the mode's hooks. #:variable is not
;; supported: the core keeps a mode's state.
;;
;; BODY runs each time the mode is turned on or off, as part of the command that did, with
;; the mode's buffer current (`buffer` is its id) and before the hooks: so it may edit
;; (in the command's undo step), `setq-local`, add local hooks and run commands, and the
;; mode's command is then `reversible`. In this file NAME reads whether the mode is on in
;; the current buffer, and (NAME ARG) runs its command.
(define-syntax (define-minor-mode stx)
  (syntax-parse stx
    [(_ name:id doc:str
        (~alt (~optional (~seq #:global global?:expr))
              (~optional (~seq #:lighter lighter:expr))
              (~optional (~seq #:keymap layer:expr))
              (~optional (~seq #:init-value init:expr))
              (~optional (~seq #:after-hook after:expr))
              (~optional (~seq #:variable variable:expr)))
        ...
        body ...)
     (define src (syntax-source stx))
     (define file (cond [(path? src) (path->string src)] [(string? src) src] [else "unknown"]))
     (unless (regexp-match? #rx"-mode$" (symbol->string (syntax-e #'name)))
       (raise-syntax-error #f "a minor mode's name ends in -mode" stx #'name))
     (when (attribute variable)
       (raise-syntax-error #f "#:variable is not supported: the core keeps whether a mode is on (read it as NAME, or (symbol-value 'NAME))"
                           stx #'variable))
     (with-syntax ([global-expr (if (attribute global?) #'global? #'#f)]
                   [lighter-expr (if (attribute lighter) #'lighter #'#f)]
                   [layer-expr (cond [(not (attribute layer)) #'#f]
                                     [(identifier? #'layer) #''layer]
                                     [else #'layer])]
                   [init-expr (if (attribute init) #'init #'#f)]
                   [on-hook (datum->syntax #'name (string->symbol (format "~a-on-hook" (syntax-e #'name))))]
                   [off-hook (datum->syntax #'name (string->symbol (format "~a-off-hook" (syntax-e #'name))))]
                   [buffer (datum->syntax #'name 'buffer)]
                   [file file]
                   [line (or (syntax-line stx) 1)])
       (with-syntax ([body-expr (if (null? (syntax->list #'(body ...)))
                                    #'#f
                                    #'(lambda (buffer) body ... (void)))]
                     [after-expr (if (attribute after)
                                     ;; After NAME-hook and NAME-on-hook or NAME-off-hook, as Emacs.
                                     #'(let ([f (after-hook-procedure (lambda _ after (void)))])
                                         (add-hook 'on-hook f)
                                         (add-hook 'off-hook f))
                                     #'(void))])
         #'(begin
             (define-syntax name (mode-reference (quote-syntax name)))
             (declare-mode! 'name doc (and global-expr #t) lighter-expr layer-expr file line
                            body-expr (and init-expr #t))
             after-expr)))]))

;; What a minor mode's name is in the file that defines it (decision 0123): read, whether it
;; is on in the current buffer, as Emacs's mode variable; called, its command, (NAME) turning
;; it on as Emacs's mode functions called from Lisp do; with `#'NAME`, the command.
(begin-for-syntax
  (struct mode-reference (id)
    #:property prop:procedure
    (lambda (self stx)
      (syntax-case stx (set!)
        [(set! _ v)
         (raise-syntax-error #f "a mode is turned on or off by running it, (NAME 1) or (NAME 0), or with (setq-local NAME #t)" stx)]
        [(_) #`(mode-run '#,(mode-reference-id self) 1)]
        [(_ arg) #`(mode-run '#,(mode-reference-id self) arg)]
        [_ (identifier? stx) #`(mode-on? '#,(mode-reference-id self))]))))

(define (mode-on? name) (true? (read-setting (symbol->string name))))

;; Run mode NAME as Emacs's mode functions run from Lisp: a positive number, nil or no
;; argument turns it on, zero or a negative number off, `'toggle` toggles. In a command (or
;; a hook's run) the mode's command runs, in its undo step; outside one, in an init file
;; while it loads, the mode's setting is set as `setopt` sets it, with the form's place, so
;; that `reload-init` turns the mode off again once the init files no longer turn it on.
(define (mode-run name arg)
  (define on?
    (cond [(eq? arg 'toggle) (not (mode-on? name))]
          [(real? arg) (positive? arg)]
          [else #t]))
  (if (current-tree-backend)
      (api:run-command (symbol->string name) (if on? 1 0))
      (setopt-at name (symbol->string name) on? (registration-here)))
  (void))

;; (function NAME), Emacs's, which `#'NAME` reads as: a function this Lisp defines (in this
;; file, or at the top level of evaluated text), else the command NAME, which need not
;; exist yet: so (add-hook 'prog-mode-hook #'display-line-numbers-mode) adds edom's mode.
;; (function (lambda ...)) is the lambda.
(define-syntax (function stx)
  (syntax-case stx ()
    [(_ id)
     (identifier? #'id)
     (cond
       [(mode-reference? (syntax-local-value #'id (lambda () #f))) #''id]
       [(identifier-binding #'id) #'id]
       [else #'(top-level-function 'id (#%variable-reference))])]
    [(_ e) #'e]))

;; NAME, unbound where it is written: a top-level function of evaluated text (eval-buffer,
;; M-:), else the command NAME.
(define (top-level-function name vr)
  (if (variable-reference->module-source vr)
      name
      (namespace-variable-value name #t (lambda () name) (variable-reference->namespace vr))))

;; (add-hook HOOK FUNCTION [DEPTH] [LOCAL] #:local? L), Emacs's: FUNCTION is a function, or
;; a command (its value, or its name: 'display-line-numbers-mode, #'jinx-mode), which each
;; run of the hook runs as a command, in the hook's buffer, a mode turned on (decision 0121).
(define (add-hook hook f [depth #f] [local #f] #:local? [local? #f])
  (api:add-hook hook (hook-function-ref 'add-hook f) depth local #:local? local?))

;; (remove-hook HOOK FUNCTION [LOCAL] #:local? L), Emacs's.
(define (remove-hook hook f [local #f] #:local? [local? #f])
  (api:remove-hook hook (hook-function-ref 'remove-hook f) local #:local? local?))

(define (hook-function-ref who f)
  (cond
    [(control-command? f) (control-command-name f)]
    [(or (procedure? f) (symbol? f) (string? f)) f]
    [else (raise-argument-error who "a function, or a command: its value or its name" f)]))

;; (define-derived-mode NAME PARENT ["Name"] "doc" [#:lighter "Name"] [#:keymap MAP] BODY ...),
;; Emacs's (decision 0061). PARENT is a major mode, edom's (text-mode, prog-mode,
;; markdown-mode, ...), a package's (helia-mode) or one defined before; #f for none. The
;; mode-line name is the string before the docstring, as Emacs writes it, or #:lighter, or
;; NAME made readable (Toy for toy-mode). #:keymap names a keymap (NAME-map without it) on in
;; the buffers of this mode and of the modes derived from it. The core makes the command
;; NAME, which turns the current buffer to the mode, and the hook NAME-hook. BODY runs as part
;; of turning a buffer to the mode (decision 0078), in that buffer (`with-current-buffer`),
;; with `buffer` bound to its id: after the bodies of the Lisp modes it derives from and
;; before the hooks, inside the command that turned the mode on, so it may `setq-local`.
(define-syntax (define-derived-mode stx)
  (syntax-parse stx
    [(_ name:id parent (~optional (~seq mode-name:str doc:str)) (~optional plain-doc:str)
        (~alt (~optional (~seq #:lighter lighter:expr))
              (~optional (~seq #:keymap layer:expr)))
        ...
        body ...)
     (define src (syntax-source stx))
     (define file (cond [(path? src) (path->string src)] [(string? src) src] [else "unknown"]))
     (unless (regexp-match? #rx"-mode$" (symbol->string (syntax-e #'name)))
       (raise-syntax-error #f "a major mode's name ends in -mode" stx #'name))
     (with-syntax ([parent-expr (syntax-case #'parent ()
                                  [p (identifier? #'p) #''p]
                                  [p #'p])]
                   [doc-expr (cond [(attribute doc) #'doc] [(attribute plain-doc) #'plain-doc] [else #'""])]
                   [mode-name-expr (cond [(attribute mode-name) #'mode-name]
                                         [(attribute lighter) #'lighter]
                                         [else #'""])]
                   ;; Emacs's define-derived-mode makes NAME-map (decision 0125).
                   [layer-expr (if (attribute layer)
                                   #'(layer-ref layer)
                                   #`(quote #,(string->symbol (format "~a-map" (syntax-e #'name)))))]
                   [hook (datum->syntax #'name (string->symbol (format "~a-hook" (syntax-e #'name))))]
                   [buffer (datum->syntax #'name 'buffer)]
                   [file file]
                   [line (or (syntax-line stx) 1)])
       (if (null? (syntax->list #'(body ...)))
           #'(declare-major-mode! 'name parent-expr doc-expr mode-name-expr layer-expr file line #f)
           #'(declare-major-mode! 'name parent-expr doc-expr mode-name-expr layer-expr file line
                                  (lambda (buffer) body ...))))]))

(define (declare-major-mode! name parent doc mode-name layer file line body)
  (define parent-name
    (cond [(not parent) #f]
          [(null? parent) #f]
          [(symbol? parent) (symbol->string parent)]
          [(string? parent) parent]
          [else (raise-argument-error 'define-derived-mode "a mode's name or #f" parent)]))
  (register-derived-mode! (symbol->string name) parent-name doc (format "~a" mode-name)
                          (and layer (layer-name layer))
                          (with-handlers ([exn:fail? (lambda (e) file)]) (source-file-string file))
                          line
                          body))

;; `major-mode`: the current buffer's major mode, a symbol, or #f when it has none (Emacs's
;; variable).
(define-syntax major-mode
  (make-variable-like-transformer #'(current-major-mode)))
(define (current-major-mode)
  (define modes (buffer-major-modes))
  (and (pair? modes) (string->symbol (car modes))))

;; (derived-mode-p 'text-mode ...): the first of the modes given that the current buffer's
;; major mode is or derives from, or #f. Emacs's.
(define (derived-mode-p . modes)
  (define chain (buffer-major-modes))
  (for/first ([m (in-list modes)]
              #:when (member (if (symbol? m) (symbol->string m) m) chain))
    m))

;; (add-to-list 'NAME ELEMENT [APPEND]): Emacs's, for a setting whose value is a list
;; (`auto-mode-alist`): ELEMENT goes first (last with APPEND) unless it is there already, and
;; the setting is set as `setopt` sets it, with this form's place.
(define-syntax (add-to-list stx)
  (syntax-case stx ()
    [(_ name element)
     #`(add-to-list-at #,(setting-name-syntax stx #'name) element #f #,(here-string stx))]
    [(_ name element append?)
     #`(add-to-list-at #,(setting-name-syntax stx #'name) element append? #,(here-string stx))]))

(define (add-to-list-at name element append? at)
  (define item (setting-value 'add-to-list element))
  (define now (read-setting name))
  (define items (if (null? now) '() now))
  (unless (list? items)
    (raise-user-error 'add-to-list "~a is not a list: ~e" name items))
  (unless (member item items)
    (setopt-at 'add-to-list name (if append? (append items (list item)) (cons item items)) at)))

;; (with-current-buffer BUFFER BODY ...): run BODY with BUFFER (an id or a name) as the
;; current buffer, as Emacs's: the buffer API reads and edits it. In a command its edits are
;; part of the command's undo step; point of the buffer that was current is as it was. The
;; buffer need not be shown.
(define-syntax-rule (with-current-buffer buffer body ...)
  (call-with-current-buffer (buffer-ref 'with-current-buffer buffer) (lambda () body ...)))

(define (buffer-ref who buffer)
  (cond
    [(exact-nonnegative-integer? buffer) buffer]
    [(string? buffer)
     (or (for/first ([b (in-list (buffer-list))] #:when (equal? (cdr b) buffer)) (car b))
         (raise-user-error who "no buffer named ~s" buffer))]
    [else (raise-argument-error who "a buffer's id or name" buffer)]))

;; (save-excursion BODY ...): run BODY, then put point back where it was, in the buffer that
;; was current, as Emacs's: where it was moves with the text inserted or deleted before it
;; meanwhile (a marker). Also when BODY fails. Point goes back in the same batch as BODY's
;; edits, so it is one transaction with them.
(define-syntax-rule (save-excursion body ...)
  (call-with-saved-point (lambda () body ...)))

(define (call-with-saved-point thunk)
  (define backend (current-buffer-backend))
  (define tree (current-tree-backend))
  (define m (make-marker (buffer-point)))
  (dynamic-wind
   void
   thunk
   (lambda ()
     (parameterize ([current-buffer-backend backend] [current-tree-backend tree])
       (buffer-set-point! (marker-position m)))
     (marker-release! m))))

;; Send a minor mode. Its keymap is the layer KEYMAP names, or NAME-map, which a list of
;; Emacs's bindings, (("KEY" . COMMAND) ...), fills.
(define (declare-mode! name doc global? lighter keymap file line [body #f] [init-value? #f])
  (define own (format "~a-map" name))
  (define bindings (and (list? keymap) keymap))
  (define layer (if (or (not keymap) bindings) own (layer-name keymap)))
  (register-mode! (symbol->string name) doc global?
                  (and lighter (format "~a" lighter))
                  layer
                  (with-handlers ([exn:fail? (lambda (e) file)]) (source-file-string file))
                  line
                  #:body body
                  #:init-value? init-value?)
  (when bindings
    (for ([b (in-list bindings)])
      (unless (and (pair? b) (string? (car b)))
        (raise-argument-error 'define-minor-mode "a keymap's binding: (\"KEY\" . COMMAND)" b))
      (bind-in 'define-minor-mode layer (car b) (cdr b))))
  (void))


;; TYPE as it goes on the wire: a choice's alternatives as strings.
(define (setting-type-datum who type)
  (define (bad) (raise-user-error who "~s is not a setting type: bool, int, number, string, path, size, value, (choice a ...), (list-of TYPE), (or TYPE ...), (cons A B)" type))
  (let loop ([t type])
    (cond
      [(memq t '(bool int number string path size value)) t]
      [(and (list? t) (pair? t) (eq? (car t) 'choice) (pair? (cdr t)))
       `(choice ,@(for/list ([c (in-list (cdr t))])
                    (cond [(symbol? c) (symbol->string c)]
                          [(string? c) c]
                          [(eq? c #t) "t"]
                          [else (bad)])))]
      [(and (list? t) (= (length t) 2) (eq? (car t) 'list-of)) `(list-of ,(loop (cadr t)))]
      [(and (list? t) (pair? t) (eq? (car t) 'or) (pair? (cdr t))) `(or ,@(map loop (cdr t)))]
      [(and (list? t) (= (length t) 3) (eq? (car t) 'cons)) `(cons ,(loop (cadr t)) ,(loop (caddr t)))]
      [else (bad)])))

;; The type a default gives, when none is written.
(define (default-type v)
  (cond [(boolean? v) 'bool] [(exact-integer? v) 'int] [(string? v) 'string] [else 'value]))

;; Send the setting; returns its name in the registry.
(define (declare-setting! name default doc type local? module-source file line)
  (define own (and (path? module-source) (source-file-string module-source)))
  (define package (or (hash-ref package-of-source (or (current-package) own "") #f)
                      (and (path? module-source) (store-package-name module-source))))
  ;; A package's setting is PACKAGE-NAME, as Emacs names a package's options (decision
  ;; 0133); a name written with the prefix already keeps it.
  (define plain (symbol->string name))
  (define full (if (and package (not (string-prefix? plain (string-append package "-"))))
                   (format "~a-~a" package plain)
                   plain))
  (define value (setting-value 'define-setting default))
  (register-setting! full
                     (setting-type-datum 'define-setting (or type (default-type default)))
                     value doc local?
                     (with-handlers ([exn:fail? (lambda (e) file)]) (source-file-string file))
                     line)
  full)

;; (symbol-value 'NAME): the value of a setting, the core's (`fill-column`), a package's
;; (`helia-author`) or one the Lisp defined, read from the core now (in a command, in its
;; buffer); else of a variable of the control Lisp (a top-level `define`). Emacs's name. A
;; guarded principal reads only its own variables: another's `define` may hold a secret
;; (spec/lisp/control-library.md#R120).
(define (symbol-value name)
  (unless (symbol? name) (raise-argument-error 'symbol-value "symbol?" name))
  (define text (symbol->string name))
  (with-handlers ([(lambda (e) (and (exn:fail:edom? e) (equal? (exn:fail:edom-kind e) "bad-input")))
                   (lambda (e)
                     (define v (lookup-variable text))
                     (if (and v (or (not (package-guarded? (current-package)))
                                    (equal? (variable-package v) (current-package))))
                         ((variable-value v))
                         (raise-user-error 'symbol-value "~a is not a setting or a variable" name)))])
    (read-setting text)))

;; ---------------------------------------------------------------------------------------------
;; Configuration: files, keys and settings (decision 0035)

;; (require "keys.rkt" ...): files next to this one. No other module paths, no `..`, no
;; absolute paths; the runtime checks again that the files are in the owner's directory.
(define-syntax (sibling-require stx)
  (syntax-parse stx
    [(_ file:str ...)
     (for ([f (in-list (syntax->list #'(file ...)))])
       (define name (syntax-e f))
       (when (or (regexp-match? #rx"^/" name)
                 (member ".." (regexp-split #rx"/" name))
                 (not (regexp-match? #rx"[.]rkt$" name)))
         (raise-syntax-error #f "require takes sibling .rkt files, such as \"keys.rkt\"" stx f)))
     #'(require file ...)]))

;; (load "private.rkt" [NOERROR]): run a sibling file now, as `require` would have, but
;; when this form runs rather than when the module is compiled; with NOERROR a file that
;; does not exist is no error, so an init file can load one that is kept out of its
;; repository (decision 0181). As Emacs's `load`, it answers t, or nil when NOERROR and
;; there is no file; any other failure (a file the host did not check, an error inside it)
;; is raised. The same names as `require` (sibling `.rkt` files), relative to the
;; directory of the file the form is in; the owner's guard checks the file as it checks
;; a required one. Its definitions stay its own: it is run for what it does.
(define-syntax (sibling-load stx)
  (syntax-case stx ()
    [(_ file arg ...)
     (let* ([src (syntax-source stx)]
            [src (if (string? src) (string->path src) src)]
            [dir (and (path? src) (complete-path? src)
                      (let-values ([(base _n _d) (split-path src)])
                        (and (path? base) (path->string base))))])
       #`(load-sibling file #,dir arg ...))]))
(define (load-sibling name dir [noerror #f])
  (unless (and (string? name)
               (regexp-match? #rx"[.]rkt$" name)
               (not (regexp-match? #rx"^/" name))
               (not (member ".." (regexp-split #rx"/" name))))
    (raise-argument-error 'load "a sibling .rkt file, such as \"private.rkt\"" name))
  (define base (or dir (current-load-relative-directory)))
  (unless base
    (error 'load "~a: no file to load it beside" name))
  (define full (simplify-path (build-path base name)))
  (cond
    [(and (given noerror) (not (file-exists? full))) #f]
    [else (dynamic-require full #f) #t]))

;; (elisp-package "lib.el" [#:allow (fn ...)] [#:effects ((command . class) ...)]
;;                [#:strict? #t]): load an unmodified Elisp library (a file, or a directory
;; holding LIB.el) as a guarded package, its interactive functions as commands
;; (elisp-lite/package.rkt). A relative path is relative to this file's directory; "~/" is
;; the home directory. Commands it cannot run (functions elisp-lite lacks) are refused and
;; said in the echo area. Load a library's dependencies first.
(define-syntax (elisp-package stx)
  (syntax-case stx ()
    [(_ path arg ...)
     (let* ([src (syntax-source stx)]
            [dir (and (path? src) (let-values ([(base _n _d) (split-path src)])
                                    (and (path? base) (path->string base))))])
       #`(load-elisp-package path #,dir arg ...))]))

;; elisp-lite's loader, required when first used. Its exports are protected (SEC-0082), so
;; they are taken with the runtime's inspector, whoever loads a package.
(define runtime-inspector (current-code-inspector))
(define (elisp-package-export name)
  (parameterize ([current-code-inspector runtime-inspector])
    (dynamic-require 'elisp-lite/package name)))

(define (load-elisp-package path base #:allow [allow '()] #:effects [effects '()]
                            #:strict? [strict? #f])
  ;; Only the owner's: a package's call would make a guarded principal of a directory it
  ;; chose, and run Elisp the owner never trusted (spec/lisp/control-library.md#R122).
  (when (package-guarded? (current-package))
    (raise (exn:fail (format "~a may not load Elisp packages: only the owner's configuration does"
                             (current-package))
                     (current-continuation-marks))))
  (define home (path->string (find-system-path 'home-dir)))
  (define full
    (cond [(regexp-match? #rx"^~/" path) (build-path home (substring path 2))]
          [(or (absolute-path? path) (not base)) (string->path path)]
          [else (build-path base path)]))
  (define load (elisp-package-export 'elisp-package-load))
  ;; In the owner's runtime a library runs as the owner, once he approved its exact content
  ;; (spec/security/principals.md#R70, R72): nothing guarded is held there. Not approved, it
  ;; is not loaded, and the message says how to approve it.
  (define approver (current-library-approver))
  (define approved
    (and approver
         (with-handlers ([exn:fail? (lambda (e) (show-message (exn-message e)) 'refused)])
           (approver (path->string (simplify-path (path->complete-path full)))))))
  (define pkg
    (cond
      [(eq? approved 'refused) #f]
      ;; Answered (NAME ((FILE SHA) ...)): it runs as the owner, named NAME.
      [approved
       (call-with-owner-library
        (cadr approved)
        (lambda () (load full #:allow allow #:effects effects #:strict? strict?
                         #:owner (car approved))))]
      [else (load full #:allow allow #:effects effects #:strict? strict?)]))
  (when pkg (report-refused-commands path pkg)))

;; Say in the echo area the commands of `pkg` that were not loaded, if any.
(define (report-refused-commands path pkg)
  (define refused ((elisp-package-export 'elisp-package-refused) pkg))
  (unless (null? refused)
    (show-message
     (format "~a: ~a not loaded, missing ~a"
             path
             (string-join (map car refused) ", ")
             (string-join (remove-duplicates (map (lambda (s) (format "~a" s)) (append* (map cdr refused))))
                          ", "))))
  (void))


;; A keymap is named by Emacs's symbol for it (decision 0136): `global-map`, evil's state
;; maps, `override-global-map`, and `NAME-mode-map` of every mode, which the core takes as
;; other names of its layers (decision 0125). These are the ones whose layers the Lisp names
;; by the core's own id.
(define keymap-layers
  '((global-map . "global")
    (evil-normal-state-map . "evil-normal")
    (evil-visual-state-map . "evil-visual")
    (evil-insert-state-map . "evil-insert")
    (evil-motion-state-map . "evil-motion")
    (evil-operator-state-map . "evil-operator-pending")))

;; The layer of keymap KEYMAP, a symbol ending in -map.
(define (layer-name keymap)
  (cond
    [(assq keymap keymap-layers) => cdr]
    [(and (symbol? keymap) (regexp-match? #rx".-map$" (symbol->string keymap)))
     (symbol->string keymap)]
    [else (raise-argument-error 'keymap
                                "a keymap's name, a symbol ending in -map: global-map, evil-normal-state-map, dired-mode-map, NAME-mode-map of a mode"
                                keymap)]))

;; (evil-define-key STATE MAP KEY DEF ...), evil's: bind each KEY to DEF in MAP for evil's
;; STATE (`'normal`, `'visual`, `'insert`, `'operator`, `'emacs`, `'motion` for normal,
;; visual and operator; or a list of them): MAP's layer for the state (`"dired-mode-map/normal"`,
;; decision 0124), or with MAP `global` (evil's `'global`) evil's own layer of the state.
(define-syntax (evil-define-key stx)
  (syntax-case stx ()
    [(_ state map pair ...)
     (let loop ([pairs (syntax->list #'(pair ...))] [binds '()])
       (cond
         [(null? pairs)
          #`(let ([layers (evil-state-layers 'evil-define-key state (evil-map-ref map))])
              #,@(reverse binds)
              (void))]
         [(null? (cdr pairs))
          (raise-syntax-error #f "keys and commands come in pairs" stx (car pairs))]
         [else
          (loop (cddr pairs)
                (cons #`(bind-in 'evil-define-key layers #,(car pairs) (command-ref #,(cadr pairs)))
                      binds))]))]))

;; evil-define-key's MAP: a bare name or a quoted one, `'global` included.
(define-syntax (evil-map-ref stx)
  (syntax-case stx (quote)
    [(_ (quote name)) (identifier? #'name) #'(quote name)]
    [(_ e) #'(layer-ref e)]))

(define (evil-state-layers who state map)
  (define states
    (for/fold ([out '()]) ([s (in-list (if (list? state) state (list state)))])
      (unless (memq s '(normal visual insert operator emacs motion))
        (raise-argument-error who "an evil state: normal, visual, insert, operator, emacs or motion" s))
      (append out (if (eq? s 'motion) '(normal visual operator) (list s)))))
  (remove-duplicates
   (for*/list ([m (in-list (if (list? map) map (list map)))]
               [base (in-value (if (eq? m 'global) "global" (layer-name m)))]
               [s (in-list states)])
     (cond
       [(not (equal? base "global")) (format "~a/~a" base s)]
       [(eq? s 'emacs) "global"]
       [(eq? s 'operator) "evil-operator-pending"]
       [else (format "evil-~a" s)]))))

;; A command as a value is given: a command value, a symbol or a string (decision 0059).
(define (command-ref-name who command)
  (cond
    [(control-command? command) (control-command-name command)]
    [(string? command) command]
    [(symbol? command) (symbol->string command)]
    [else (raise-argument-error who "a command: a command value, a symbol or a string" command)]))

;; A command as written: a bare name stands for the command of that name, whether this
;; file defines it with `define-command` (whose name is the command's) or the core does,
;; and even where the language binds the name to a function (`switch-to-buffer`). Any other
;; expression is evaluated: a quoted symbol, a string, a command value, or #f to unbind.
;; These macros are `syntax-case` rather than `syntax-parse`: an init file is expanded from
;; source at every start, and hundreds of `leader` forms expand measurably faster so.
(define-syntax (command-ref stx)
  (syntax-case stx ()
    [(_ name) (identifier? #'name) #'(quote name)]
    [(_ e) #'e]))

;; A keymap as written: its name, or a list of names; any other expression is evaluated, and
;; must give a keymap's name (a symbol) or a list of them.
(define-syntax (layer-ref stx)
  (syntax-case stx ()
    [(_ (name ...)) #'(list (layer-ref name) ...)]
    [(_ name) (identifier? #'name) #'(quote name)]
    [(_ e) #'(keymap-value e)]))

(define (keymap-value v)
  (cond [(symbol? v) v]
        [(and (list? v) (andmap symbol? v)) v]
        [else (raise-argument-error 'keymap "a keymap's name, a symbol such as global-map, or a list of them" v)]))

;; The layers of a keymap's name or a list of them; a string is a layer the Lisp made itself
;; (a mode's NAME-map).
(define (layer-list layer)
  (for/list ([l (in-list (if (list? layer) layer (list layer)))])
    (if (string? l) l (layer-name l))))

(define (check-key who key)
  (unless (string? key) (raise-argument-error who "a key sequence, a string such as \"C-c u\"" key)))

;; Bind `key` to `command` in each layer, with an optional which-key label; a command of #f
;; takes the binding away instead, so that what is under it applies.
(define (bind-in who layers key command [label #f])
  (check-key who key)
  (define name (and command (command-ref-name who command)))
  (for ([layer (in-list (layer-list layers))])
    (if name
        (bind-key! layer key name #:label label)
        (unbind-key! layer key))))

;; (keymap-set LAYER KEY COMMAND): bind KEY (docs/reference/protocol.md section 10, "C-c u") to
;; COMMAND in LAYER, a layer's short name, its name as a string, or a list of them. As
;; Emacs's `keymap-set`. COMMAND #f unbinds, as `keymap-unset` does.
(define-syntax (keymap-set stx)
  (syntax-case stx ()
    [(_ layer key command) #'(bind-in 'keymap-set (layer-ref layer) key (command-ref command))]))

;; (keymap-unset LAYER KEY): remove the binding of KEY in LAYER, so that what is under it
;; applies: a lower layer's binding, or nothing (Emacs's `keymap-unset`). To make a key do
;; nothing instead, bind it to `ignore`. `reload-init` without the line gives the key back.
(define-syntax (keymap-unset stx)
  (syntax-case stx ()
    [(_ layer key) #'(bind-in 'keymap-unset (layer-ref layer) key #f)]))

;; (leader KEY COMMAND [LABEL]): bind SPC KEY in evil's leader map, labelled for which-key.
;; COMMAND #f unbinds, as `leader-unset` does.
(define-syntax (leader stx)
  (syntax-case stx ()
    [(_ key command) #'(leader-bind key (command-ref command) #f)]
    [(_ key command label) #'(leader-bind key (command-ref command) label)]))

(define (leader-bind key command label)
  (check-key 'leader key)
  (bind-in 'leader "evil-leader" (string-append "SPC " key) command label))

;; (leader-unset KEY): remove SPC KEY from evil's leader map, with its which-key name.
(define (leader-unset key)
  (check-key 'leader-unset key)
  (unbind-key! "evil-leader" (string-append "SPC " key)))

;; (localleader MAP KEY COMMAND [LABEL]): bind KEY in the localleader map of MAP, a mode's
;; keymap (`dired-mode-map`): what SPC m (evil-localleader-key) and C-c SPC m
;; (evil-localleader-alt-key) lead to in the mode's buffers (decision 0142).
(define-syntax (localleader stx)
  (syntax-case stx ()
    [(_ map key command) #'(localleader-bind (layer-ref map) key (command-ref command) #f)]
    [(_ map key command label) #'(localleader-bind (layer-ref map) key (command-ref command) label)]))

(define (localleader-bind map key command label)
  (check-key 'localleader key)
  (bind-in 'localleader (format "~a/localleader" (layer-name map)) key command label))

;; (leader-group KEY LABEL): name the prefix SPC KEY for which-key ("SPC b" is "Buffer").
(define (leader-group key label)
  (check-key 'leader-group key)
  (label-key! "evil-leader" (string-append "SPC " key) label))

;; (define-keys LAYER KEY COMMAND ...): bind each KEY to its COMMAND in LAYER, which may be
;; a list of layers. A COMMAND of #f unbinds its KEY.
(define-syntax (define-keys stx)
  (syntax-case stx ()
    [(_ layer pair ...)
     (let loop ([pairs (syntax->list #'(pair ...))] [binds '()])
       (cond
         [(null? pairs)
          #`(let ([layers (layer-ref layer)])
              #,@(reverse binds)
              (void))]
         [(null? (cdr pairs))
          (raise-syntax-error #f "keys and commands come in pairs" stx (car pairs))]
         [else
          (loop (cddr pairs)
                (cons #`(bind-in 'define-keys layers #,(car pairs) (command-ref #,(cadr pairs)))
                      binds))]))]))

;; (keymap-label LAYER KEY LABEL): name a prefix or a binding of LAYER for which-key; #f
;; takes the name away.
(define-syntax (keymap-label stx)
  (syntax-case stx ()
    [(_ layer key label)
     #'(let ([k key])
         (check-key 'keymap-label k)
         (for ([l (in-list (layer-list (layer-ref layer)))])
           (label-key! l k label)))]))

(define (setting command . args)
  (apply api:run-command command args)
  (void))

;; (setopt NAME VALUE [NAME VALUE ...]): set settings, each checked against its type, as
;; Emacs's `setopt` (decisions 0053, 0133). NAME is one of the core's (`font`,
;; `fill-column`, `candidate-rows`), a mode's (`global-display-line-numbers-mode`) or a
;; package's, written PACKAGE-NAME (`helia-author`), which may be set before the package
;; loads. The core records where it was set (this file and line), so that `reload-init` puts
;; it back to its default once the init files no longer set it. A symbol value is passed as
;; its name, a list as a list, #f as false; `describe-variable` says what each setting takes.
(define-syntax (setopt stx)
  (syntax-case stx ()
    [(_ name value rest ...)
     (let loop ([pairs (syntax->list #'(name value rest ...))] [out '()])
       (cond
         [(null? pairs) #`(begin #,@(reverse out) (void))]
         [(null? (cdr pairs))
          (raise-syntax-error #f "takes names and values in pairs: (setopt NAME VALUE ...)" stx (car pairs))]
         [else
          (loop (cddr pairs)
                (cons #`(setopt-at 'setopt #,(setting-name-syntax stx (car pairs)) #,(cadr pairs)
                                   #,(here-string stx))
                      out))]))]))

;; (setq-local NAME VALUE): the current buffer's own value of a core setting a buffer may
;; have its own of (`fill-column`, `comment-syntax`); '() takes the global one again. In a
;; command: an init file has no buffer of its own.
(define-syntax (setq-local stx)
  (syntax-case stx ()
    [(_ name value)
     #`(setq-local-at #,(setting-name-syntax stx #'name) value)]))

(define-for-syntax (setting-name-syntax stx name)
  (syntax-case name (quote)
    [(quote id) (identifier? #'id) (symbol->string (syntax-e #'id))]
    [id (identifier? #'id) (symbol->string (syntax-e #'id))]
    [_ (raise-syntax-error #f "the setting's name is a symbol, such as font or helia-author"
                           stx name)]))

;; "FILE:LINE" of `stx`, or #f.
(define-for-syntax (here-string stx)
  (define src (syntax-source stx))
  (define file (cond [(path? src) (path->string src)] [(string? src) src] [else #f]))
  (and file (syntax-line stx) #`(setting-location #,file #,(syntax-line stx))))

(define (setting-location file line)
  (format "~a:~a" (with-handlers ([exn:fail? (lambda (e) file)]) (source-file-string file))
          line))

;; A value as a setting takes it on the wire.
(define (setting-value who v)
  (cond
    [(or (string? v) (boolean? v) (exact-integer? v)) v]
    ;; Emacs's nil and t, written in quoted data.
    [(eq? v 'nil) '()]
    [(eq? v 't) #t]
    [(symbol? v) (symbol->string v)]
    [(and (real? v) (rational? v)) (number->string (exact->inexact v))]
    [(list? v) (map (lambda (x) (setting-value who x)) v)]
    ;; A pair, as `auto-mode-alist`'s ("\\.toy\\'" . toy-mode): a list of the two.
    [(pair? v) (list (setting-value who (car v)) (setting-value who (cdr v)))]
    [else (raise-argument-error who "a string, symbol, boolean, number or list" v)]))

;; "helia-author" is the package helia's setting author; "font" is the core's.
(define (setopt-at who name value at)
  ;; The core takes the name as it is written, a package's as PACKAGE-NAME (decision 0133).
  (setting "package-set" "" name (setting-value who value) (or at "")))

;; The buffer is the current one, which in `with-current-buffer` (a mode's body) need not be
;; the one keys act on: the core is told which.
(define (setq-local-at name value)
  (define v (setting-value 'setq-local value))
  (if (current-tree-backend)
      (setting "setq-local" name v (current-buffer-id))
      (setting "setq-local" name v)))

;; (use-package NAME
;;   [#:source "github:someone/foo"]   ; or https://, ssh://, git@host:path, an absolute path
;;   [#:load-path "~/src/foo"]         ; or a local directory, used as it is (no git)
;;   [#:pin "v1.2"]                    ; a tag, branch or commit; the default branch without
;;   [#:main "foo.rkt"]                ; the file to load: NAME.rkt, main.rkt or NAME.el
;;   [#:grants (network processes files (process "git") (process "git" #:args ("status" ...))
;;              (net "host") (file "/dir"))]
;;   [#:commands (cmd ...)] [#:modes (mode ...)]                  ; load on first use
;;   [#:hook (prog-mode (text-mode . foo-mode) ((h1 h2) . foo-mode))]
;;   [#:bind (("C-c f" . foo-do) :map foo-mode-map ("C-c k" . foo-kill))] [#:bind* ...]
;;   [#:bind ([remap kill-line] . foo-kill)]          ; remap a command (decision 0100)
;;   [#:bind (:prefix-map foo-prefix-map :prefix "C-c p" ("f" . foo-find))]
;;   [#:bind-keymap ("C-c p" . foo-command-map)] [#:bind-keymap* ...]  ; a key to its keymap
;;   [#:after (bar baz)]               ; or bar, (:all bar baz), (:any bar (:all x y))
;;   [#:custom (setting value) ...]    ; setopt; the setting's whole name, as Emacs's
;;   [#:init form ...]                 ; runs here, before the package loads
;;   [#:config form ...]               ; runs once the package is trusted and has loaded
;;   [#:demand #t] [#:defer #t]        ; load at once, or only at a first use; any true
;;                                     ; #:defer (a number too) is #:defer #t
;;   [#:disabled #t])
;;
;; Declare a package (decisions 0065, 0080 to 0084), with Emacs's use-package keywords. With
;; #:source edom fetches it with git once the init files have loaded, at the commit
;; packages.lock records or else at #:pin; with #:load-path it reads that directory as it
;; is. It asks the owner to trust its content (and that of the packages its #:depends
;; brings, in one question), and loads it, at once or, with #:commands, #:modes, #:hook or
;; #:bind, at the first use of one of them; #:after holds a load at once until those
;; packages have loaded. Without #:source or #:load-path it names a package edom has:
;; #:custom, #:bind, #:hook, #:init, #:config and #:disabled configure it.
;;
;; As in use-package: a #:hook HOOK without "-hook" or "-functions" gets "-hook"; a bare
;; HOOK runs NAME-mode (NAME if it ends in -mode); the function is the package's command
;; (a mode is turned on). #:bind binds in the global layer, #:bind* in
;; override-global-map, above the modes' layers; :map names a layer (a short name, a
;; string, or a mode's layer the package makes, bound once it has loaded); a key
;; [remap CMD] remaps CMD; :prefix-map MAP :prefix KEY [:menu-name NAME] makes the layer
;; MAP, binds KEY to it and binds the keys after it in MAP (bind-key's). #:bind-keymap
;; binds a key to a keymap (a layer) the package makes: typing it loads the package, and
;; the keys typed are read in the keymap once it has. Each #:custom
;; is a `setopt`, recorded at this form's line, which may come before the package defines
;; the setting. #:disabled #t runs neither #:init nor #:config.
;; The keywords use-package takes (decision 0137): Emacs's use-package's, written `#:`, and
;; edom's own (#:source, #:grants, #:modes, #:main).
(define-for-syntax use-package-keywords
  '(#:source #:load-path #:pin #:main #:grants #:commands #:modes #:mode #:hook #:bind #:bind*
    #:bind-keymap #:bind-keymap* #:after #:custom #:init #:config #:disabled #:demand #:defer))

;; Refuse a keyword use-package does not take, naming those it does; an Emacs `:keyword` says
;; how edom writes it.
(define-for-syntax (check-use-package-keywords stx)
  (for ([part (in-list (cddr (syntax->list stx)))])
    (define d (syntax-e part))
    (cond
      [(and (keyword? d) (not (memq d use-package-keywords)))
       (raise-syntax-error #f
                           (format "#:~a is not one of use-package's keywords: ~a" (keyword->string d)
                                   (string-join (map (lambda (k) (format "#:~a" (keyword->string k)))
                                                     use-package-keywords)
                                                " "))
                           stx part)]
      [(and (symbol? d) (regexp-match? #rx"^:." (symbol->string d)))
       (raise-syntax-error #f
                           (format "use-package's keywords are written #:~a, not ~a"
                                   (substring (symbol->string d) 1) d)
                           stx part)]
      [else (void)])))

(define-syntax (use-package stx)
  (syntax-case stx ()
    [(_ name . _) (identifier? #'name) (check-use-package-keywords stx)]
    [_ (raise-syntax-error #f "takes the package's name first: (use-package NAME #:KEYWORD ...)" stx)])
  (syntax-parse stx
    [(_ name:id (~alt (~optional (~seq #:source source:expr))
                      (~optional (~seq #:load-path load-path:expr))
                      (~optional (~seq #:pin pin:expr))
                      (~optional (~seq #:main main:expr))
                      (~optional (~seq #:grants (grant ...)))
                      (~optional (~seq #:commands (command:id ...)))
                      (~optional (~seq #:modes (mode:id ...)))
                      (~optional (~seq #:mode mode-spec))
                      (~optional (~seq #:hook hook-spec))
                      (~optional (~seq #:bind bind-spec))
                      (~optional (~seq #:bind* bind*-spec))
                      (~optional (~seq #:bind-keymap keymap-spec))
                      (~optional (~seq #:bind-keymap* keymap*-spec))
                      (~optional (~seq #:after after-spec))
                      (~optional (~seq #:custom (custom:id value:expr (~optional comment:str)) ...+))
                      (~optional (~seq #:init init-e:expr ...+))
                      (~optional (~seq #:config config-e:expr ...+))
                      (~optional (~seq #:disabled disabled:expr))
                      (~optional (~seq #:demand demand:expr))
                      (~optional (~seq #:defer defer:expr)))
        ...)
     (define package (symbol->string (syntax-e #'name)))
     (define (names ids) (map (lambda (i) (symbol->string (syntax-e i))) (or ids '())))
     ;; An argument of (process "git" #:args ("status" ...)): a string, `_` any one, `...`
     ;; any further (spec/security/grants-trust.md#R57), sent as "x", ("any"), ("rest").
     (define (arg-datum a)
       (define v (syntax-e a))
       (cond [(string? v) v]
             [(eq? v '_) '("any")]
             [(eq? v '...) '("rest")]
             [else (raise-syntax-error #f "an argument is a string, _ or ..." stx a)]))
     (define (grant-datum g)
       (syntax-case g ()
         [word (identifier? #'word) (symbol->string (syntax-e #'word))]
         [(kind target kw (arg ...))
          (and (identifier? #'kind) (string? (syntax-e #'target)) (eq? (syntax-e #'kw) '#:args))
          (list (symbol->string (syntax-e #'kind)) (syntax-e #'target) "#:args"
                (map arg-datum (syntax->list #'(arg ...))))]
         [(kind target) (and (identifier? #'kind) (string? (syntax-e #'target)))
          (list (symbol->string (syntax-e #'kind)) (syntax-e #'target))]
         [_ (raise-syntax-error #f "a grant is network, processes or files, or (process \"git\"), (net \"host\") or (file \"/dir\")" stx g)]))
     ;; use-package's :custom names the setting whole, as Emacs's (decision 0133).
     (define (custom-name c) (symbol->string (syntax-e c)))
     (define at (here-string stx))
     (define hooks (if (attribute hook-spec) (use-package-hooks stx #'hook-spec package) '()))
     ;; #:mode: (REGEXP . MODE) pairs for auto-mode-alist; a bare REGEXP is the package's
     ;; own name's, as use-package's :mode.
     (define auto-modes (if (attribute mode-spec) (use-package-auto-modes stx #'mode-spec package) '()))
     (define binds
       (append (if (attribute bind-spec) (use-package-binds stx #'bind-spec #f) '())
               (if (attribute bind*-spec) (use-package-binds stx #'bind*-spec #t) '())
               (if (attribute keymap-spec) (use-package-keymaps stx #'keymap-spec #f) '())
               (if (attribute keymap*-spec) (use-package-keymaps stx #'keymap*-spec #t) '())))
     (define after (and (attribute after-spec) (use-package-after stx #'after-spec)))
     (define builtin? (not (or (attribute source) (attribute load-path))))
     #`(let ([off? #,(if (attribute disabled) #'disabled #'#f)])
         (declare-use-package! #,package
                               #,(if (attribute source) #'source #'"")
                               #,(if (attribute pin) #'pin #'"")
                               #,(if (attribute main) #'main #'"")
                               '#,(map grant-datum (or (attribute grant) '()))
                               '#,(names (attribute command))
                               ;; A built-in package's modes are edom's already: #:mode
                               ;; only adds to auto-mode-alist (the core refuses MODES
                               ;; without #:source or #:load-path).
                               '#,(remove-duplicates (append (names (attribute mode))
                                                             (if builtin? '() (map cdr auto-modes))))
                               '#,hooks
                               off?
                               #,(or at #'#f)
                               #,(if (attribute load-path) #'load-path #'"")
                               '#,(or after '())
                               (list #,@(for/list ([b (in-list binds)])
                                          #`(list (use-package-layer '#,(car b)) #,@(cdr b))))
                               (cond [#,(if (attribute demand) #'(true? demand) #'#f) "demand"]
                                     [#,(if (attribute defer) #'(true? defer) #'#f) "defer"]
                                     [else ""]))
         #,@(for/list ([c (in-list (or (attribute custom) '()))]
                       [v (in-list (or (attribute value) '()))])
              #`(setopt-at 'use-package #,(custom-name c) #,v #,(or at #'#f)))
         (unless off?
           #,@(for/list ([m (in-list auto-modes)])
                #`(add-to-list-at "auto-mode-alist" '(#,(car m) . #,(string->symbol (cdr m))) #f
                                  #,(or at #'#f)))
           #,@(or (attribute init-e) '())
           #,@(if (attribute config-e)
                  (list #`(use-package-config! #,package #,builtin?
                                               (lambda () #,@(attribute config-e))))
                  '())
           (void)))]))

;; `#:mode` as use-package reads it: "REGEXP", ("REGEXP" . MODE), or a list of them, as
;; (REGEXP . "MODE") pairs.
(define-for-syntax (use-package-auto-modes stx spec package)
  (define (bad)
    (raise-syntax-error #f "#:mode takes \"REGEXP\", (\"REGEXP\" . MODE), or a list of them" stx spec))
  (define (item d)
    (cond [(string? d) (cons d package)]
          [(and (pair? d) (string? (car d)) (symbol? (cdr d))) (cons (car d) (symbol->string (cdr d)))]
          [else (bad)]))
  (define d (syntax->datum spec))
  (cond [(or (string? d) (and (pair? d) (string? (car d)) (symbol? (cdr d)))) (list (item d))]
        [(list? d) (map item d)]
        [else (bad)]))

;; `#:hook` as use-package reads it: (HOOK FUNCTION) pairs, as strings.
(define-for-syntax (use-package-hooks stx spec package)
  (define (bad)
    (raise-syntax-error #f "#:hook takes HOOK, (HOOK . FUNCTION), ((HOOK ...) . FUNCTION), or a list of them" stx spec))
  (define (hook-name h)
    (define s (symbol->string h))
    (if (regexp-match? #rx"-(hook|functions)$" s) s (string-append s "-hook")))
  (define own (if (regexp-match? #rx"-mode$" package) package (string-append package "-mode")))
  (define (hooks-of h)
    (cond [(symbol? h) (list h)]
          [(and (pair? h) (list? h) (andmap symbol? h)) h]
          [else (bad)]))
  (define (item d)
    (cond [(symbol? d) (list (list (hook-name d) own))]
          [(and (pair? d) (symbol? (cdr d)))
           (for/list ([h (in-list (hooks-of (car d)))])
             (list (hook-name h) (symbol->string (cdr d))))]
          [else (bad)]))
  (define d (syntax->datum spec))
  (cond [(symbol? d) (item d)]
        [(and (pair? d) (symbol? (cdr d))) (item d)]
        [(list? d) (apply append (map item d))]
        [else (bad)]))

;; `#:bind` as use-package and bind-key read it: entries (LAYER KEY COMMAND) with LAYER #f
;; (global, or override-global-map for #:bind*), a symbol or a string; KEY a key, or
;; "<remap> <CMD>" for [remap CMD]; and for `:prefix-map MAP :prefix KEY [:menu-name
;; NAME]` the entry (LAYER KEY "MAP" "prefix-map" "NAME"), the entries after it in "MAP"
;; until the next :map or :prefix-map.
(define-for-syntax (use-package-binds stx spec star?)
  (define d (syntax->datum spec))
  (define default (if star? "override-global-map" #f))
  (define (bad)
    (raise-syntax-error #f "#:bind takes (\"KEY\" . COMMAND), or a list of them, with :map LAYER before a layer's and :prefix-map MAP :prefix \"KEY\" before a prefix map's" stx spec))
  (define (key-of k)
    (cond [(string? k) k]
          ;; [remap CMD], which Racket reads as (remap CMD).
          [(and (list? k) (= (length k) 2) (eq? (car k) 'remap) (symbol? (cadr k)))
           (format "<remap> <~a>" (cadr k))]
          [else (bad)]))
  (define (entry layer e)
    (unless (and (pair? e) (or (symbol? (cdr e)) (string? (cdr e))))
      (bad))
    (list layer (key-of (car e)) (if (symbol? (cdr e)) (symbol->string (cdr e)) (cdr e))))
  (define (name-of v) (if (symbol? v) (symbol->string v) v))
  (define (keyword? x) (and (symbol? x) (regexp-match? #rx"^:" (symbol->string x))))
  (cond
    [(and (pair? d) (not (keyword? (car d))) (not (list? (cdr d)))) (list (entry default d))]
    [(list? d)
     ;; `base`: the layer :map named; `layer`: where entries bind; `pending`: a prefix map
     ;; named and not yet put out, as (MAP KEY NAME), KEY and NAME #f until given.
     (let loop ([xs d] [base default] [layer default] [pending #f] [out '()])
       ;; Put the pending prefix map's entry out: the keys after it bind in MAP.
       (define (flush)
         (cond
           [(not pending) (values layer out)]
           [(not (cadr pending))
            (raise-syntax-error #f (format "#:bind's :prefix-map ~a needs :prefix \"KEY\" too" (car pending)) stx spec)]
           [else (values (car pending)
                         (cons (list base (cadr pending) (car pending) "prefix-map"
                                     (or (caddr pending) ""))
                               out))]))
       (cond
         [(null? xs) (let-values ([(_ out) (flush)]) (reverse out))]
         [(eq? (car xs) ':map)
          (unless (and (pair? (cdr xs)) (or (symbol? (cadr xs)) (string? (cadr xs)))) (bad))
          (let-values ([(_ out) (flush)])
            (loop (cddr xs) (cadr xs) (cadr xs) #f out))]
         [(eq? (car xs) ':prefix-map)
          (unless (and (pair? (cdr xs)) (or (symbol? (cadr xs)) (string? (cadr xs)))) (bad))
          (let-values ([(_ out) (flush)])
            (loop (cddr xs) base base (list (name-of (cadr xs)) #f #f) out))]
         [(memq (car xs) '(:prefix :menu-name))
          (unless (and (pair? (cdr xs)) (string? (cadr xs))) (bad))
          (unless pending
            (raise-syntax-error #f (format "#:bind's ~a comes after :prefix-map" (car xs)) stx spec))
          (loop (cddr xs) base layer
                (case (car xs)
                  [(:prefix) (list (car pending) (cadr xs) (caddr pending))]
                  [(:menu-name) (list (car pending) (cadr pending) (cadr xs))]
                  [else pending])
                out)]
         [(keyword? (car xs))
          (raise-syntax-error #f (format "#:bind's ~a is not supported: bind keys to commands, with :map for a layer and :prefix-map and :prefix for a prefix map" (car xs)) stx spec)]
         [else
          (let-values ([(layer out) (flush)])
            (loop (cdr xs) base layer #f (cons (entry layer (car xs)) out)))]))]
    [else (bad)]))

;; `#:bind-keymap` as use-package reads it: ("KEY" . KEYMAP) or a list of them, each sent
;; as (LAYER KEY "KEYMAP" "keymap"), LAYER #f (global, or override-global-map for
;; #:bind-keymap*).
(define-for-syntax (use-package-keymaps stx spec star?)
  (define d (syntax->datum spec))
  (define layer (if star? "override-global-map" #f))
  (define (bad)
    (raise-syntax-error #f "#:bind-keymap takes (\"KEY\" . KEYMAP), or a list of them" stx spec))
  (define (entry e)
    (unless (and (pair? e) (string? (car e)) (or (symbol? (cdr e)) (string? (cdr e)))) (bad))
    (list layer (car e) (if (symbol? (cdr e)) (symbol->string (cdr e)) (cdr e)) "keymap"))
  (cond
    [(and (pair? d) (string? (car d))) (list (entry d))]
    [(list? d) (map entry d)]
    [else (bad)]))

;; `#:after` as sent: names as strings, lists kept, :all and :any as ":all" and ":any".
(define-for-syntax (use-package-after stx spec)
  (define (conv d)
    (cond [(symbol? d) (symbol->string d)]
          [(and (pair? d) (list? d)) (map conv d)]
          [else (raise-syntax-error #f "#:after takes package names, (:all ...) and (:any ...)" stx spec)]))
  (conv (syntax->datum spec)))

;; The layer a #:bind entry names: #f for global-map, else a keymap's name.
(define (use-package-layer layer)
  (cond
    [(not layer) "global"]
    [(string? layer) layer]
    [else (layer-name layer)]))

(define (declare-use-package! name source pin main grants commands modes hooks disabled at
                              load-path after binds load)
  (for ([v (in-list (list source pin main load-path))])
    (unless (string? v) (raise-argument-error 'use-package "string?" v)))
  (setting "use-package-declare" name source pin main grants commands modes hooks
           (true? disabled) (or at "") load-path after binds load))

;; `#:config`: for a package of edom's, it runs now; for one fetched or read, once the
;; runtime has loaded it (the core asks only after the owner trusted it). Its error is said
;; in the echo area and does not undo the load.
(define (use-package-config! name builtin? thunk)
  (define (run)
    (with-handlers ([exn:fail?
                     (lambda (e)
                       (show-message (format "use-package ~a: #:config failed: ~a" name
                                             (exn-message e))))])
      (thunk)))
  (if builtin? (run) (add-package-config! name run)))

;; (package-enable 'envrc), (package-disable 'helia): a package's commands, keys and hooks
;; come and go. Disabling a package not loaded yet is remembered for when it loads.
(define (package-name who name)
  (cond [(symbol? name) (symbol->string name)]
        [(string? name) name]
        [else (raise-argument-error who "(or/c symbol? string?)" name)]))
(define (package-enable name) (setting "package-enable" (package-name 'package-enable name)))
(define (package-disable name) (setting "package-disable" (package-name 'package-disable name)))

;; (packages): every package, as (name kind version enabled? ((key value) ...)), in a
;; command (it asks the core's tree; an init file uses M-x list-packages instead).
(define (packages) (package-list))

;; ---------------------------------------------------------------------------------------------
;; The echo area and the minibuffer (decision 0059)

;; (message "Loaded %s" x): say Emacs's `format` of the arguments (decision 0131) in the
;; echo area and *Messages*, and return it, as Emacs's does (decision 0076): `M-:` and
;; `C-x C-e` show the value.
(define (message fmt . args)
  (cond
    ;; (message nil) clears the echo area, as Emacs's.
    [(or (not fmt) (null? fmt)) (show-message "") #f]
    [else
     (unless (string? fmt) (raise-argument-error 'message "a format string" fmt))
     (define text (apply emacs-format fmt args))
     (show-message text)
     text]))

;; Progress reporters, as Emacs's (decision 0102): the mode line shows MESSAGE, with the
;; percent between MIN and MAX when they are given, while the command runs:
;;   (define r (make-progress-reporter "Counting" 0 100))
;;   (progress-reporter-update r 50)
;;   (progress-reporter-done r)
;; A reporter is done when its command ends, too. `progress-reporter-update`'s SUFFIX is
;; put after the message.
(struct progress-reporter (id message min max) #:mutable)
(define next-progress-reporter 0)

(define (make-progress-reporter msg [min-value #f] [max-value #f] [current-value #f] . _)
  (unless (string? msg) (raise-argument-error 'make-progress-reporter "string?" msg))
  (set! next-progress-reporter (add1 next-progress-reporter))
  (define r (progress-reporter next-progress-reporter msg
                               (and (exact-integer? min-value) min-value)
                               (and (exact-integer? max-value) max-value)))
  (progress-send r (or current-value (progress-reporter-min r)) #f)
  r)

(define (progress-reporter-update r [value #f] [suffix #f])
  (unless (progress-reporter? r)
    (raise-argument-error 'progress-reporter-update "progress-reporter?" r))
  (progress-send r value suffix)
  (void))

(define (progress-reporter-done r)
  (unless (progress-reporter? r)
    (raise-argument-error 'progress-reporter-done "progress-reporter?" r))
  (api:run-command "progress-reporter-done" (progress-reporter-id r))
  (void))

(define (progress-send r value suffix)
  (api:run-command "progress-reporter-update"
                   (progress-reporter-id r)
                   (if (string? suffix)
                       (string-append (progress-reporter-message r) suffix)
                       (progress-reporter-message r))
                   (or (progress-reporter-min r) '())
                   (or (progress-reporter-max r) '())
                   (if (exact-integer? value) value '())))

;; The readers (decision 0075) return the owner's answer to the command that asks, as
;; Emacs's do: (let ([name (read-string "Name: ")]) (insert name)). The command waits for
;; the answer; the editor does not (invariant 5): keys, other commands and hooks go on while
;; the prompt is open. Leaving the prompt (C-g) signals `quit`, which `condition-case`
;; catches; uncaught, it ends the command and the echo area says "Quit". A prompt is
;; `local`: a `pure` command cannot open one. Only a command can ask (not an init file, not
;; a hook), and one prompt is open at a time, as Emacs's minibuffer.

;; An optional argument Emacs leaves out as nil: #f and '() are both.
(define (given v) (and v (not (null? v)) v))

(define (check-string who what v)
  (unless (string? v) (raise-argument-error who (format "~a, a string" what) v)))

(define (history-name who history)
  (cond
    [(not (given history)) #f]
    [(symbol? history) (symbol->string history)]
    [(string? history) history]
    [else (raise-argument-error who "a history's name, a symbol" history)]))

;; (read-string PROMPT [INITIAL-INPUT HISTORY DEFAULT-VALUE]), Emacs's: read any text. An
;; empty answer is DEFAULT-VALUE when one is given. HISTORY names the list M-p and M-n walk.
(define (read-string prompt [initial #f] [history #f] [default #f])
  (check-string 'read-string "the prompt" prompt)
  (define init (or (given initial) ""))
  (check-string 'read-string "the initial input" init)
  (define answer (minibuffer-read prompt #:initial init
                                  #:history (history-name 'read-string history)))
  (if (and (given default) (equal? answer "")) default answer))

;; (completing-read PROMPT COLLECTION [PREDICATE REQUIRE-MATCH INITIAL-INPUT HIST DEF]
;;                  [#:category C]), Emacs's: read one of COLLECTION, a list of strings or
;; symbols, or of (TEXT ANNOTATION) lists whose annotation shows beside the candidate.
;; PREDICATE, if given, keeps the candidates it is true of. As in Emacs, any text is taken
;; unless REQUIRE-MATCH is true. CATEGORY (edom's) says what the candidates are, for
;; marginalia: command, variable, package, theme, workspace, buffer, bookmark or project.
(define (completing-read prompt collection [predicate #f] [require-match #f] [initial #f]
                         [history #f] [default #f] #:category [category #f])
  (check-string 'completing-read "the prompt" prompt)
  (define init (or (given initial) ""))
  (check-string 'completing-read "the initial input" init)
  ;; COLLECTION is a list (of strings, symbols, (TEXT ANNOTATION) pairs of strings, or an
  ;; alist's entries, whose keys are the candidates) or a hash table (its keys), as Emacs's;
  ;; PREDICATE is called with the entry, or with a hash table's key and value.
  (define (key k)
    (cond [(string? k) k]
          [(symbol? k) (symbol->string k)]
          [else (raise-argument-error 'completing-read "a string or a symbol as a candidate" k)]))
  (define candidates
    (cond
      [(list? collection)
       (for/list ([c (in-list collection)]
                  #:when (or (not (given predicate)) (true? (predicate c))))
         (cond
           [(or (string? c) (symbol? c)) (key c)]
           [(and (list? c) (= (length c) 2) (string? (car c)) (string? (cadr c))) c]
           [(and (pair? c) (or (string? (car c)) (symbol? (car c)))) (key (car c))]
           [else (raise-argument-error 'completing-read
                                       "a string, a symbol, (text annotation) or an alist entry" c)]))]
      [(hash? collection)
       (sort (for/list ([(k v) (in-hash collection)]
                        #:when (or (not (given predicate)) (true? (predicate k v))))
               (key k))
             string<?)]
      [else (raise-argument-error 'completing-read "a list or a hash table of candidates"
                                  collection)]))
  (define answer
    (minibuffer-read prompt #:initial init #:candidates candidates
                     #:require-match? (and (given require-match) #t)
                     #:history (history-name 'completing-read history)
                     #:category (and category (format "~a" category))))
  (if (and (given default) (equal? answer "")) default answer))

;; (minibuffer-contents): what is typed in the prompt this code opened, or #f when none of
;; its own is open. Emacs's, but it never reads another's prompt or a password.
(define (minibuffer-contents)
  (define typed (in-own-prompt (lambda () (api:run-command "minibuffer-contents"))))
  (and (string? typed) typed))

;; What THUNK answers, or #f when the open prompt is another's: the core refuses that
;; (spec/security/principals.md#R24).
(define (in-own-prompt thunk)
  (with-handlers ([(lambda (e) (and (exn:fail:edom? e)
                                    (equal? (exn:fail:edom-kind e) "effect-denied")))
                   (lambda (e) #f)])
    (thunk)))

;; (minibuffer-set-candidates CANDIDATES), edom's: make CANDIDATES (strings or (TEXT
;; ANNOTATION) lists) those of the prompt this code opened, shown as they are and in their
;; order: from then on this code matches them to what is typed. #f when no prompt of its own
;; is open. Called from a timer the command set before it asked.
(define (minibuffer-set-candidates candidates)
  (unless (list? candidates)
    (raise-argument-error 'minibuffer-set-candidates "a list of candidates" candidates))
  (true? (in-own-prompt (lambda () (api:run-command "minibuffer-set-candidates" candidates)))))

;; (y-or-n-p PROMPT): #t for y, #f for n, which answer at once (Emacs's).
(define (y-or-n-p prompt)
  (check-string 'y-or-n-p "the prompt" prompt)
  (equal? "y" (minibuffer-read (string-append prompt "(y or n) ") #:candidates '("y" "n")
                               #:require-match? #t #:kind 'y-or-n)))

;; (yes-or-no-p PROMPT): #t for yes, #f for no, typed out and entered with RET (Emacs's).
(define (yes-or-no-p prompt)
  (check-string 'yes-or-no-p "the prompt" prompt)
  (equal? "yes" (minibuffer-read (string-append prompt "(yes or no) ")
                                 #:candidates '("yes" "no") #:require-match? #t)))

;; (read-number PROMPT [DEFAULT]): a number, asked again until the answer is one; an empty
;; answer is DEFAULT when one is given. Emacs's.
(define (read-number prompt [default #f])
  (check-string 'read-number "the prompt" prompt)
  (unless (or (not default) (number? default))
    (raise-argument-error 'read-number "a number or #f" default))
  (define shown
    (if default
        (regexp-replace #rx"(: *)?$" prompt (format " (default ~a): " default))
        prompt))
  (let loop ()
    (define answer (string-trim (minibuffer-read shown #:history "read-number")))
    ;; What Emacs's reader takes as a number: integers (`#x10` too) and finite floats, not
    ;; Racket's exact rationals (`1/2`) or `+inf.0`.
    (define n (string->number answer 10))
    (cond
      [(and default (equal? answer "")) default]
      [(and n (real? n)
            (or (exact-integer? n) (and (inexact? n) (= n n) (< (abs n) +inf.0))))
       n]
      [else (show-message "Please enter a number.") (loop)])))

;; (read-passwd PROMPT [CONFIRM] [DEFAULT]): read a password (Emacs's, decision 0094). The
;; input is drawn as bullets, kept in no history, only a key the owner pressed enters it,
;; and the log's record of the typing is blanked. With CONFIRM it is asked twice, again
;; until both agree. An empty answer is DEFAULT when one is given.
(define (read-passwd prompt [confirm #f] [default #f])
  (check-string 'read-passwd "the prompt" prompt)
  (unless (or (not default) (string? default))
    (raise-argument-error 'read-passwd "a string or #f" default))
  (define (ask p)
    (define answer (minibuffer-read p #:kind 'secret))
    (if (and default (equal? answer "")) default answer))
  (let loop ()
    (define first (ask prompt))
    (cond
      [(not confirm) first]
      [(equal? first (ask "Confirm password: ")) first]
      [else (show-message "The two passwords differ; type it again") (loop)])))

;; (read-file-name PROMPT [DIR] [DEFAULT] [MUSTMATCH] [INITIAL]): read a file's name with
;; completion (Emacs's, decision 0094). The input starts as DIR (the default directory of
;; the buffer without one), followed by INITIAL. The answer is an absolute path: DEFAULT
;; (relative to DIR) when the input is left as it started, else what was typed, relative to
;; DIR. With MUSTMATCH true a file that is not there is refused ("[No match]") and asked
;; again. A file the owner picks in a guarded package's prompt is that package's to read
;; for the session, and with #:to-write #t to write too, without a question
;; (spec/security/grants-trust.md#R58).
(define (read-file-name prompt [dir #f] [default #f] [mustmatch #f] [initial #f]
                        #:history [history #f] #:to-write [to-write #f])
  (read-path 'read-file-name (if to-write 'file-for-writing 'file)
             prompt dir default mustmatch initial history))

;; (read-directory-name PROMPT [DIR] [DEFAULT] [MUSTMATCH] [INITIAL]): as read-file-name,
;; for a directory; with MUSTMATCH, one that is not a directory is refused.
(define (read-directory-name prompt [dir #f] [default #f] [mustmatch #f] [initial #f]
                             #:history [history #f])
  (read-path 'read-directory-name 'directory prompt dir default mustmatch initial history))

(define (read-path who kind prompt dir0 default0 mustmatch initial0 history)
  (check-string who "the prompt" prompt)
  (define-values (dir default initial) (values (given dir0) (given default0) (given initial0)))
  (for ([v (list dir default initial)] [what '("the directory" "the default" "the initial input")])
    (unless (or (not v) (string? v)) (raise-argument-error who (format "~a, a string or #f" what) v)))
  (minibuffer-read prompt #:initial (or initial "") #:require-match? (and (given mustmatch) #t)
                   #:history (history-name who (or history 'file-name-history))
                   #:kind kind #:dir dir #:default default))

;; (read-char [PROMPT]): the character the owner types next (Emacs's; a character, not an
;; integer), RET as #\return. C-g leaves it, signalling `quit`.
(define (read-char [prompt ""])
  (check-string 'read-char "the prompt" prompt)
  (define answer (minibuffer-read prompt #:kind 'char))
  (if (equal? answer "") #\return (string-ref answer 0)))

;; (read-buffer PROMPT [DEFAULT] [REQUIRE-MATCH]): a buffer's name, completed from the
;; buffers (Emacs's); an empty answer is DEFAULT when one is given.
(define (read-buffer prompt [default #f] [require-match #f])
  (check-string 'read-buffer "the prompt" prompt)
  (completing-read prompt (map cdr (buffer-list)) #f require-match #f 'buffer-name-history
                   (if (exact-nonnegative-integer? default) (buffer-name default) default)
                   #:category 'buffer))

;; The region (decisions 0095, 0141): evil's visual selection in the current buffer, or
;; without evil (and in insert state) the active region between point and the mark.
;; `region-beginning` and `region-end` signal an error when there is none, as Emacs's do;
;; `region-active-p` says whether there is one, `use-region-p` whether it is not empty too.
(define (region-or-error who)
  (or (buffer-region)
      (raise-arguments-error who "The mark is not set now, so there is no region")))
(define (region-beginning) (pos (car (region-or-error 'region-beginning))))
(define (region-end) (pos (cadr (region-or-error 'region-end))))
(define (use-region-p)
  (define r (buffer-region))
  (and r (< (car r) (cadr r)) #t))
(define (region-active-p) (and (buffer-region) #t))

;; (condition-case VAR BODY (quit HANDLER ...) (error HANDLER ...) ...), Emacs's: BODY's
;; value, or if it signals, the first handler of a condition it is: `quit` (the owner left
;; a prompt, C-g), `error` (any error but `quit`, as in Emacs) or `t` (anything). VAR is
;; bound to the condition in the handler; `error-message-string` says it.
;;
;; A handler's head is an error symbol of Emacs's or a list of them (condition.rkt): it
;; matches a raised value whose conditions include one of them, `t` anything. A handler
;; with no forms answers nil.
(define-syntax (condition-case stx)
  (syntax-case stx ()
    [(_ var body clause ...)
     (identifier? #'var)
     (with-syntax ([(handler ...)
                    (for/list ([c (in-list (syntax->list #'(clause ...)))])
                      (define (bad)
                        (raise-syntax-error #f "a handler is (CONDITION FORM ...), CONDITION an error symbol such as error, quit or user-error, a list of them, or t" stx c))
                      (syntax-case c ()
                        [(condition form ...)
                         (let ([head (syntax->datum #'condition)])
                           (and (or (symbol? head)
                                    (and (list? head) (pair? head) (andmap symbol? head)))
                                (not (keyword? head))))
                         (let ([head (syntax->datum #'condition)])
                           (with-syntax ([(f ...) (if (null? (syntax->list #'(form ...)))
                                                      #'(nil)
                                                      #'(form ...))])
                             #`(cons '#,(if (symbol? head) (list head) head)
                                     (lambda (var) f ...))))]
                        [_ (bad)]))])
       #'(call-with-condition-case (lambda () body) (list handler ...)))]))

(define (quit-condition? e) (and (exn:fail:edom? e) (equal? (exn:fail:edom-kind e) "quit")))

(define (call-with-condition-case thunk handlers)
  (with-handlers ([(lambda (e) (not (exn:break? e)))
                   (lambda (e)
                     (define conds (exn-conditions e))
                     (define h
                       (for/first ([h (in-list handlers)]
                                   #:when (for/or ([c (in-list (car h))])
                                            (or (eq? c 't) (and (memq c conds) #t))))
                         (cdr h)))
                     (if h (h e) (raise e)))])
    (thunk)))

;; (ignore-errors BODY ...), Emacs's: BODY's value, or nil if it signals an error.
(define-syntax-rule (ignore-errors body ...)
  (call-with-condition-case (lambda () '() body ...) (list (cons '(error) (lambda (e) '())))))

;; (unwind-protect BODY UNWIND ...), Emacs's: BODY's value; the UNWIND forms run however
;; BODY ends, by returning, an error or a cancellation.
(define-syntax-rule (unwind-protect body unwind ...)
  (dynamic-wind void (lambda () body) (lambda () unwind ... (void))))

;; (signal CONDITION DATA), Emacs's: signal error symbol CONDITION (condition.rkt) with DATA,
;; a list, its message as Emacs prints it: for `error` and `file-error` the first string and
;; the rest after a colon; for the others the condition's message and DATA.
(define (signal name data)
  (define items (if (list? data) data (list data)))
  (define (text head items show)
    (define shown (string-join (map show items) ", "))
    (cond [(null? items) head]
          [(equal? head "") shown]
          [else (string-append head ": " shown)]))
  (define (prin1 v) (emacs-format "%S" v))
  (define (princ v) (emacs-format "%s" v))
  (define (first-string default)
    (if (and (pair? items) (string? (car items)))
        (values (car items) (cdr items))
        (values default items)))
  (unless (and (symbol? name) (not (eq? name 't)))
    (raise-argument-error 'signal "an error symbol" name))
  (case name
    [(quit) (raise-edom-error "quit" "Quit")]
    [(error)
     (define-values (head rest) (first-string "peculiar error"))
     (raise (exn:fail:user (text head rest prin1) (current-continuation-marks)))]
    [(user-error) (signal-condition 'user-error (text "" items princ))]
    [(arith-error) (signal-condition 'arith-error (text "Arithmetic error" items prin1))]
    [(wrong-type-argument)
     (signal-condition 'wrong-type-argument (text "Wrong type argument" items prin1))]
    [(file-error)
     (define-values (head rest) (first-string "File error"))
     (signal-condition 'file-error (text head rest princ))]
    [else (signal-condition name (text (symbol->string name) items prin1))]))

;; What a condition says: an error's message, "Quit" for `quit`.
(define (error-message-string e)
  (cond
    [(quit-condition? e) "Quit"]
    [(exn? e) (exn-message e)]
    [else (format "~a" e)]))

;; ---------------------------------------------------------------------------------------------
;; Transactions, as `after-change-functions` hears them (decision 0059)

(define (transaction? v) (hook? v))
(define-syntax-rule (define-transaction-fields [name field] ...)
  (begin
    (define (name t)
      (unless (hook? t) (raise-argument-error 'name "transaction?" t))
      (field t))
    ...))
;; The buffer (or #f when the nodes changed are in none), the revision after it, who made it
;; ("user", "lisp", ...), how many changes of text and properties, 'edit, 'undo or 'redo, and
;; the tree changes: (inserted NODE PARENT), (removed NODE PARENT), (moved NODE PARENT),
;; (attr NODE "name").
(define-transaction-fields
  [transaction-buffer hook-buffer]
  [transaction-revision hook-rev]
  [transaction-source hook-source]
  [transaction-changes hook-changes]
  [transaction-kind hook-kind]
  [transaction-tree hook-tree])

;; ---------------------------------------------------------------------------------------------
;; Invocation context

;; The prefix argument of the command being run: an integer, or #f if none was given. `C-u`
;; alone is 4 and `-` alone is -1.
(define (prefix-arg) (current-prefix-arg))

;; `prefix-numeric-value` is api.rkt's: (prefix-numeric-value) is the prefix argument, or 1 if
;; there is none; (prefix-numeric-value v) does the same for a given integer or #f.

;; The arguments the command was invoked with, a list. Empty when a key ran the command.
(define (invoke-args) (current-invoke-args))

;; ---------------------------------------------------------------------------------------------
;; The library's functions of the buffer (decision 0139): searches, lines, text properties,
;; overlays, files, timers. A buffer of the core is searched by the core (protocol 17), which
;; has the text: nothing is copied here. A buffer the Lisp keeps itself (`with-temp-buffer`)
;; is answered here, over its string (text.rkt), the same way.

;; The answer to GET (a protocol 17 query, offsets from 0) for the current buffer.
(define (text-query get)
  (define t (current-tree-backend))
  (if (and t (not (temp-buffer? (current-buffer-backend))))
      ((tree-backend-query t) get)
      (text-answer (api:buffer-substring 0 (buffer-point-max)) get (case-fold?))))

(define temp-buffers (make-weak-hasheq))
(define (temp-buffer? b) (hash-ref temp-buffers b #f))

;; Whether searches fold case: the setting case-fold-search, #t when there is no core to ask.
;; In a command it is read once for each buffer the command reads it in, and read again
;; after the command runs a command (`setopt` and `setq-local` among them) or waits on a
;; prompt: a loop of string-match asks the core once, not each time (api.rkt's
;; `setting-generation`).
(define case-fold-known #f) ; #f, or (vector CONTEXT TREE GENERATION VALUE)
(define (case-fold?)
  (define context (current-invoke-context))
  (define tree (current-tree-backend))
  (define known case-fold-known)
  (cond
    [(and known
          (eq? (vector-ref known 0) context)
          (eq? (vector-ref known 1) tree)
          (= (vector-ref known 2) (setting-generation)))
     (vector-ref known 3)]
    [else
     (define generation (setting-generation))
     (define value
       (with-handlers ([(lambda (e) (not (exn:break? e))) (lambda (e) 'unknown)])
         (true? (read-setting "case-fold-search"))))
     (cond
       [(eq? value 'unknown) #t]
       [else
        ;; Outside a command nothing ends the reading's life: it is not kept.
        (set! case-fold-known
              (and (not (eq? context no-invoke-context))
                   (vector context tree generation value)))
        value])]))

;; The core's groups, (S0 E0 S1 E1 ...) from 0, as the match data's: 1-based pairs.
(define (buffer-groups flat)
  (list->vector
   (let loop ([xs flat])
     (cond [(null? xs) '()]
           [(null? (car xs)) (cons #f (loop (cddr xs)))]
           [else (cons (cons (pos (car xs)) (pos (cadr xs))) (loop (cddr xs)))]))))

(define (search-failed who what noerror bound forward?)
  (cond
    [(not (given noerror))
     (signal-condition 'search-failed (format "Search failed: ~s" what))]
    [else
     (unless (eq? noerror #t)
       (goto-char (if (given bound) bound (if forward? (point-max) (point-min)))))
     #f]))

;; One search of REGEXP forward (or backward), COUNT times: point at the end of the last
;; match (its start, backward), the match data its groups. Emacs's.
(define (buffer-search who regexp what bound noerror count forward?)
  (unless (string? regexp) (raise-argument-error who "stringp" regexp))
  (when (given bound) (check-position who bound))
  (define n (if (given count) count 1))
  (define fwd? (if (negative? n) (not forward?) forward?))
  ;; A bound behind the search's direction is an error, as Emacs's.
  (when (given bound)
    (define b (max 1 (min bound (point-max))))
    (when (if fwd? (< b (point)) (> b (point)))
      (raise (exn:fail:user "The search bound is on the wrong side of point"
                            (current-continuation-marks)))))
  (let loop ([k (abs n)] [found #f])
    (cond
      [(zero? k)
       (cond [found
              (lib:set-match-data! found #f)
              (goto-char (if fwd? (cdr (vector-ref found 0)) (car (vector-ref found 0))))
              (point)]
             [else (point)])]
      [else
       (define limit (and (given bound) (off (min bound (point-max)))))
       (define v (text-query `(search ,regexp ,(buffer-point) ,(or limit '()) ,(not fwd?))))
       (cond
         [(null? v) (search-failed who what noerror bound fwd?)]
         [else
          (define g (buffer-groups v))
          (define-values (s e) (values (car (vector-ref g 0)) (cdr (vector-ref g 0))))
          (goto-char (if fwd? e s))
          (loop (sub1 k) g)])])))

(define (re-search-forward regexp [bound #f] [noerror #f] [count #f])
  (buffer-search 're-search-forward regexp regexp bound noerror count #t))
(define (re-search-backward regexp [bound #f] [noerror #f] [count #f])
  (buffer-search 're-search-backward regexp regexp bound noerror count #f))
(define (search-forward string [bound #f] [noerror #f] [count #f])
  (buffer-search 'search-forward (lib:regexp-quote string) string bound noerror count #t))
(define (search-backward string [bound #f] [noerror #f] [count #f])
  (buffer-search 'search-backward (lib:regexp-quote string) string bound noerror count #f))

;; (looking-at REGEXP): whether the text after point matches REGEXP, which sets the match
;; data; `looking-at-p` leaves it alone.
(define (looking-at regexp [inhibit-modify #f])
  (define v (text-query `(looking-at ,regexp ,(buffer-point))))
  (cond [(null? v) #f]
        [else (unless (given inhibit-modify) (lib:set-match-data! (buffer-groups v) #f)) #t]))
(define (looking-at-p regexp) (looking-at regexp #t))
;; (looking-back REGEXP [LIMIT]): whether a match of REGEXP ends at point, starting no
;; earlier than LIMIT.
(define (looking-back regexp [limit #f] [greedy #f])
  (define v (text-query `(looking-back ,regexp ,(buffer-point)
                                       ,(if (given limit) (off (max 1 limit)) 0))))
  (cond [(null? v) #f]
        [else (lib:set-match-data! (buffer-groups v) #f) #t]))

;; (string-match REGEXP STRING [START]), Emacs's, folding case as case-fold-search says.
(define (string-match regexp s [start #f])
  (lib:string-match regexp s start #:fold (case-fold?)))
(define (string-match-p regexp s [start #f])
  (lib:string-match-p regexp s start #:fold (case-fold?)))
(define (replace-regexp-in-string regexp rep s [fixedcase #f] [literal #f] [subexp #f] [start #f])
  (lib:replace-regexp-in-string regexp rep s fixedcase literal subexp start #:fold (case-fold?)))

;; (match-string N [STRING]): the text group N of the last match matched: of STRING after a
;; string-match, else of the buffer.
(define (match-string n [s #f])
  (cond
    [(given s) (lib:match-string-of n s)]
    [else
     (define b (lib:match-beginning n))
     (define e (lib:match-end n))
     (and b e (buffer-substring b e))]))

;; (replace-match NEWTEXT [FIXEDCASE LITERAL STRING SUBEXP]), Emacs's: the text of group
;; SUBEXP (0, the whole match) of the last match replaced by NEWTEXT, in STRING (returning
;; it) or in the buffer (point after the replacement). `\&`, `\N` and `\\` in NEWTEXT
;; stand for the match, group N and a backslash, unless LITERAL. Without FIXEDCASE, a match
;; all in capitals makes the replacement capitals, one capitalized capitalizes it.
(define (replace-match newtext [fixedcase #f] [literal #f] [string #f] [subexp #f])
  (define m (lib:match-data*))
  (unless m (raise (exn:fail:user "replace-match: no match to replace" (current-continuation-marks))))
  (define n (if (given subexp) subexp 0))
  (define groups (lib:mdata-groups m))
  (define g (and (< n (vector-length groups)) (vector-ref groups n)))
  (unless g (raise (exn:fail:user (format "replace-match: group ~a did not match" n) (current-continuation-marks))))
  (cond
    [(given string)
     (define text (lib:expand-replacement newtext groups string (given literal)))
     (define replaced (substring string (car g) (cdr g)))
     (string-append (substring string 0 (car g))
                    (if (given fixedcase) text (case-like replaced text))
                    (substring string (cdr g)))]
    [else
     (define text (lib:expand-replacement newtext groups #f (given literal)
                                          (lambda (gr) (buffer-substring (car gr) (cdr gr)))))
     (define replaced (buffer-substring (car g) (cdr g)))
     (delete-region (car g) (cdr g))
     (goto-char (car g))
     (insert (if (given fixedcase) text (case-like replaced text)))
     #f]))

(define case-like lib:case-like)

;; ----- lines, Emacs's ---------------------------------------------------------------------

;; (forward-line [N]): to the start of the Nth line from this one; the count of lines it
;; could not move.
(define (forward-line [n 1])
  (define v (text-query `(forward-line ,(buffer-point) ,(if (given n) n 1))))
  (buffer-set-point! (car v))
  (cadr v))
(define (line-beginning-position [n 1])
  (pos (car (text-query `(forward-line ,(buffer-point) ,(sub1 (if (given n) n 1)))))))
(define (line-end-position [n 1])
  (define start (car (text-query `(forward-line ,(buffer-point) ,(sub1 (if (given n) n 1))))))
  (pos (text-query `(line-end ,start))))
(define (beginning-of-line [n 1]) (goto-char (line-beginning-position n)) #f)
(define (end-of-line [n 1]) (goto-char (line-end-position n)) #f)
(define (line-number-at-pos [p #f] [absolute #f])
  (define at (if (given p) p (point)))
  (check-in-buffer 'line-number-at-pos at)
  (text-query `(line-number ,(off at))))
(define (count-lines start end [ignore-invisible #f])
  (check-in-buffer 'count-lines start)
  (check-in-buffer 'count-lines end)
  (text-query `(count-lines ,(off start) ,(off end))))
(define (bolp) (let ([c (char-before)]) (or (not c) (char=? c #\newline))))
(define (eolp) (let ([c (char-after)]) (or (not c) (char=? c #\newline))))
(define (bobp) (= (point) (point-min)))
(define (eobp) (= (point) (point-max)))

;; ----- text properties and overlays ---------------------------------------------------------

;; Emacs's names of the faces the themes draw, as the core names them: each
;; `font-lock-*-face` the syntax faces' documentation names (`describe-face`), and those of
;; Emacs 29's tree-sitter levels that mean the same.
(define emacs-faces
  '((font-lock-keyword-face . "keyword") (font-lock-string-face . "string")
    (font-lock-comment-face . "comment") (font-lock-comment-delimiter-face . "comment")
    (font-lock-type-face . "type")
    (font-lock-function-name-face . "function") (font-lock-function-call-face . "function")
    (font-lock-constant-face . "constant") (font-lock-number-face . "number")
    (font-lock-operator-face . "operator") (font-lock-punctuation-face . "punctuation")
    (font-lock-bracket-face . "punctuation") (font-lock-delimiter-face . "punctuation")
    (font-lock-misc-punctuation-face . "punctuation")
    (font-lock-builtin-face . "builtin") (font-lock-preprocessor-face . "attribute")
    (font-lock-escape-face . "escape") (font-lock-doc-face . "docstring")
    (font-lock-property-name-face . "property") (font-lock-property-use-face . "property")))

;; A property's value as the core keeps it: a symbol (a face) as its name.
(define (property-value v)
  (cond [(assq v emacs-faces) => cdr]
        [(symbol? v) (symbol->string v)]
        [(or (null? v) (not v)) '()]
        [else (setting-value 'put-text-property v)]))

;; (put-text-property START END PROP VALUE): part of the command's edit, one undo step with
;; it. In a buffer of the Lisp's own (with-temp-buffer) there are no properties.
(define (put-text-property start end prop value [object #f])
  (check-in-buffer 'put-text-property start)
  (check-in-buffer 'put-text-property end)
  (define t (current-tree-backend))
  (when (and t (not (temp-buffer? (current-buffer-backend))) (not (= start end)))
    ((tree-backend-op! t) (op-set-prop (off (min start end)) (off (max start end))
                                       (property-name 'put-text-property prop)
                                       (property-value value))))
  #f)
(define (remove-text-properties start end props [object #f])
  (let loop ([ps props])
    (when (pair? ps)
      (put-text-property start end (car ps) '())
      (loop (if (pair? (cdr ps)) (cddr ps) '()))))
  #t)
;; (defface FACE SPEC DOC): define FACE as Emacs's `defface` does (decision 0149), drawn in
;; colours relative to the theme. SPEC is a list of (DISPLAY ATTRIBUTE VALUE ...): DISPLAY
;; `t` or `default` for every theme, or conditions such as `((background dark))` for the
;; dark or the light ones (other conditions are taken as true). The attributes are
;; :foreground and :background (`"#rrggbb"`, or the name of one of the theme's colours:
;; `"error"`, `"success"`, `"keyword"`), :inherit (a face), :weight (`bold`, `normal`) and
;; :slant (`italic`, `normal`). Returns FACE.
(define-syntax (defface stx)
  (syntax-case stx ()
    [(_ face spec doc rest ...)
     (identifier? #'face)
     #'(define-face 'face spec doc)]))

(define (face-name who v)
  (cond [(assq v emacs-faces) => cdr]
        [(symbol? v) (symbol->string v)]
        [(string? v) v]
        [else (raise-argument-error who "a face" v)]))

(define (define-face face spec doc)
  (unless (string? doc) (raise-argument-error 'defface "a docstring" doc))
  (unless (list? spec) (raise-argument-error 'defface "a list of (DISPLAY ATTRIBUTE VALUE ...)" spec))
  ;; Which themes a display applies to: 'all, 'light or 'dark.
  (define (applies display)
    (cond [(memq display '(t default)) 'all]
          [(list? display)
           (cond [(member '(background dark) display) 'dark]
                 [(member '(background light) display) 'light]
                 [else 'all])]
          [else (raise-argument-error 'defface "a display: t or a list of conditions" display)]))
  (define attrs (make-hash)) ; (cons which attribute) -> value
  (for ([clause (in-list spec)])
    (unless (and (pair? clause) (list? (cdr clause)) (even? (length (cdr clause))))
      (raise-argument-error 'defface "(DISPLAY ATTRIBUTE VALUE ...)" clause))
    (define which (applies (car clause)))
    (let loop ([ps (cdr clause)])
      (unless (null? ps)
        (define key (car ps))
        (unless (memq key '(:foreground :background :inherit :weight :slant))
          (error 'defface "~a: edom does not draw ~a (it draws :foreground, :background, :inherit, :weight and :slant)" face key))
        (hash-set! attrs (cons which key) (cadr ps))
        (loop (cddr ps)))))
  (define (attr which key) (hash-ref attrs (cons which key) (lambda () (hash-ref attrs (cons 'all key) #f))))
  (define (colors key)
    (define light (attr 'light key))
    (define dark (attr 'dark key))
    (for ([c (list light dark)])
      (when (and c (not (string? c))) (raise-argument-error 'defface "a colour: \"#rrggbb\" or a theme's colour's name" c)))
    (cond [(and (not light) (not dark)) '()]
          [(equal? light dark) (list light)]
          [(and light dark) (list light dark)]
          [else (list (or light dark))]))
  ;; :weight, :slant and :inherit: edom's faces have one of each for every theme, so a value
  ;; given under one display condition applies to both kinds, as a colour does; the
  ;; every-theme clause's first, and a light and a dark value that differ give none.
  (define (either key)
    (or (hash-ref attrs (cons 'all key) #f)
        (let ([light (hash-ref attrs (cons 'light key) #f)]
              [dark (hash-ref attrs (cons 'dark key) #f)])
          (if (and light dark) (and (equal? light dark) light) (or light dark)))))
  (define (flag key on off)
    (define v (either key))
    (cond [(not v) 'unset]
          [(eq? v on) #t]
          [(memq v (list off 'normal 'regular)) #f]
          [else (raise-argument-error 'defface (format "~a or ~a" on off) v)]))
  (define inherit (either ':inherit))
  (register-face! (face-definition (symbol->string face) doc
                                   (and inherit (face-name 'defface inherit))
                                   (colors ':foreground) (colors ':background)
                                   (flag ':slant 'italic 'normal) (flag ':weight 'bold 'normal)))
  face)

;; (add-face-text-property START END FACE): the text drawn in FACE. edom draws one face a
;; character, so FACE takes the place of the face there was.
(define (add-face-text-property start end face [appendp #f] [object #f])
  (put-text-property start end 'face face))

;; An overlay: the runtime's id of a range of the core's, which moves with the edits.
(struct overlay (id buffer [props #:mutable])
  #:property prop:custom-write
  (lambda (o port mode) (fprintf port "#<overlay ~a>" (overlay-id o))))
(define next-overlay 0)
(define (overlayp v) (overlay? v))


;; (make-overlay START END): an overlay of the current buffer; in a command.
(define (make-overlay start end [buffer #f] [front-advance #f] [rear-advance #f])
  (check-in-buffer 'make-overlay start)
  (check-in-buffer 'make-overlay end)
  (set! next-overlay (add1 next-overlay))
  (define o (overlay next-overlay (current-buffer-id) '()))
  (api:run-command "overlay-make" (overlay-id o) (off start) (off end) #:buffer (overlay-buffer o))
  o)
(define (move-overlay o start end [buffer #f])
  (api:run-command "overlay-make" (overlay-id o) (off start) (off end) #:buffer (overlay-buffer o))
  (for ([p (in-list (overlay-props o))]) (overlay-apply o (car p) (cdr p)))
  o)
(define (overlay-apply o prop value)
  (case prop
    [(face) (api:run-command "overlay-face" (overlay-id o) (if (given value) (property-value value) '())
                             #:buffer (overlay-buffer o))]
    [(after-string) (api:run-command "overlay-after-string" (overlay-id o)
                                     (if (string? value) value '()) #:buffer (overlay-buffer o))]
    [else (void)]))
;; (overlay-put OVERLAY PROP VALUE): `face` and `after-string` are drawn; any property is
;; kept, for overlay-get.
(define (overlay-put o prop value)
  (set-overlay-props! o (cons (cons prop value) (filter (lambda (p) (not (eq? (car p) prop))) (overlay-props o))))
  (overlay-apply o prop value)
  value)
(define (overlay-get o prop) (let ([p (assq prop (overlay-props o))]) (and p (cdr p))))
(define (delete-overlay o)
  (api:run-command "overlay-delete" (overlay-id o) #:buffer (overlay-buffer o))
  #f)
(define (overlay-place o)
  (define v (with-current-buffer (overlay-buffer o) (text-query `(overlay ,(overlay-id o)))))
  (and (pair? v) v))
(define (overlay-start o) (let ([v (overlay-place o)]) (and v (pos (car v)))))
(define (overlay-end o) (let ([v (overlay-place o)]) (and v (pos (cadr v)))))

;; ----- files, through the runtime's guard (SEC-0070) ------------------------------------------
;;
;; These read files as the code that asks: the owner's init and commands read what the owner
;; may; a guarded package only its own directory and what the owner granted it, the guard
;; asking the owner about the rest.

(define (file-exists-p name) (let ([p (lib:expand-file-name name)]) (or (file-exists? p) (directory-exists? p))))
(define (file-directory-p name) (directory-exists? (lib:expand-file-name name)))
(define (file-regular-p name) (file-exists? (lib:expand-file-name name)))
(define (file-readable-p name)
  (define p (lib:expand-file-name name))
  (and (or (file-exists? p) (directory-exists? p))
       (memq 'read (file-or-directory-permissions p)) #t))
;; A file the OS refuses a sandboxed runtime (EPERM), or the runtime's guard refuses its
;; package, read by the core under the grants of the principal whose code runs, below the
;; granted directory's handle (spec/security/broker.md#R66, R80, R82): what lets remote
;; control's `eval`, which runs control Lisp in a sandboxed runtime of its own, read files
;; under its `files` capability (principals D43). `convert` turns the core's answer into
;; what `thunk` answers.
(define (brokered-file op path thunk [convert values])
  (define broker (current-file-broker))
  (define (os-refused? e)
    (or (exn:fail:guard-refused? e)
        (and (exn:fail:filesystem:errno? e)
             (equal? (exn:fail:filesystem:errno-errno e) '(1 . posix)))))
  (if broker
      (with-handlers ([os-refused? (lambda (e) (convert (broker op (path->string* path) #f)))])
        (parameterize ([current-file-refusal-deferred #t])
          (thunk)))
      (thunk)))
(define (path->string* p) (if (path? p) (path->string p) p))

;; (directory-files DIRECTORY [FULL MATCH NOSORT]): the names in DIRECTORY, `.` and `..`
;; among them as Emacs lists them; FULL makes them absolute, MATCH an Emacs regexp keeps
;; those it matches.
(define (directory-files dir [full #f] [match #f] [nosort #f])
  (define d (lib:expand-file-name dir))
  (define names (append '("." "..")
                        (brokered-file 'list d (lambda () (map path->string (directory-list d))))))
  (define kept (if (given match)
                   (filter (lambda (n) (lib:string-match match n #f #:fold #f #:set? #f)) names)
                   names))
  (define sorted (if (given nosort) kept (sort kept string<?)))
  (if (given full) (map (lambda (n) (string-append (lib:file-name-as-directory d) n)) sorted) sorted))
;; (insert-file-contents FILE): FILE's text inserted after point, point before it, as
;; Emacs's; answers (FILE CHARACTERS).
(define (insert-file-contents file [visit #f] [beg #f] [end #f] [replace #f])
  (define p (lib:expand-file-name file))
  (define text
    (brokered-file 'read p
                   (lambda () (call-with-input-file p port->string))
                   (lambda (latin-1) (bytes->string/utf-8 (string->bytes/latin-1 latin-1) #\uFFFD))))
  (define part (substring text (if (given beg) beg 0) (if (given end) (min end (string-length text)) (string-length text))))
  (define here (point))
  (insert part)
  (goto-char here)
  (list p (string-length part)))

;; (fetch-url URL): the page at URL, an http: or https: URL, fetched with GET by the core for
;; the package whose code runs, under its net grants (spec/security/broker.md#R79): every
;; redirect is checked as URL was, and a host it was not granted is refused, the owner
;; asked. Answers (URL CONTENT-TYPE BODY): the URL after redirects, the Content-Type or
;; #f, and the body's bytes as a Latin-1 string. The sandbox has no network of its own.
(define (fetch-url url)
  (unless (string? url) (raise-argument-error 'fetch-url "stringp" url))
  (define broker (current-net-broker))
  (unless broker
    (error 'fetch-url "no network here: fetch-url needs the core"))
  (broker url))

;; (getenv VARIABLE): the environment's value, or #f. Guarded code sees the environment
;; without its secrets (SEC-0092: its guard gives it only locale, time, paths and the
;; terminal's variables), as racket/base's `getenv` does for it.
(define (getenv name)
  (unless (string? name) (raise-argument-error 'getenv "stringp" name))
  (racket:getenv name))

;; (with-temp-buffer BODY ...): BODY with a new, empty buffer current, the Lisp's own and in
;; no window, gone afterwards; its value is BODY's. Searches, lines and insert-file-contents
;; work in it, as in any buffer; it has no text properties and no undo.
(define-syntax-rule (with-temp-buffer body ...)
  (call-with-temp-buffer (lambda () body ...)))
(define (call-with-temp-buffer thunk)
  (define b (make-string-buffer))
  (hash-set! temp-buffers b #t)
  (parameterize ([current-buffer-backend b]) (thunk)))
;; (buffer-string): the whole buffer's text, Emacs's.
(define (buffer-string) (buffer-substring (point-min) (point-max)))

;; ----- timers -----------------------------------------------------------------------------
;;
;; A timer's function is subscribed to the core's `timer-event-handler` and its timer is the
;; core's (core/src/timers.rs): the core says when it is due and runs it as a hook's run,
;; with the current buffer current, held to its budget.

(struct timer (function [handler #:mutable])
  #:property prop:custom-write
  (lambda (t port mode) (fprintf port "#<timer ~a>" (timer-handler t))))
(define (timerp v) (timer? v))

(define (start-timer who secs repeat idle? f args)
  (unless (procedure? f) (raise-argument-error who "a function" f))
  (define (seconds v what)
    (cond [(not (given v)) '()]
          [(exact-nonnegative-integer? v) v]
          [(and (real? v) (>= v 0)) (number->string (exact->inexact v))]
          [else (raise-argument-error who (format "~a: seconds, or nil" what) v)]))
  (define run (lambda _ (apply f args)))
  (api:add-hook 'timer-event-handler run)
  (define entry (for/first ([h (in-list (recorded-hooks))] #:when (eq? (hook-entry-proc h) run)) h))
  (define t (timer run (hook-entry-id entry)))
  (api:run-command "timer-start" (timer-handler t) (seconds secs "SECS") (seconds repeat "REPEAT") idle?)
  t)

;; (run-with-timer SECS REPEAT FUNCTION ARGS ...): FUNCTION with ARGS in SECS seconds, and
;; every REPEAT seconds after if REPEAT is a number. Emacs's.
(define (run-with-timer secs repeat f . args) (start-timer 'run-with-timer secs repeat #f f args))
;; (run-with-idle-timer SECS REPEAT FUNCTION ARGS ...): once edom has been idle (no key
;; typed) for SECS seconds; with REPEAT, each time it is idle that long again.
(define (run-with-idle-timer secs repeat f . args)
  (start-timer 'run-with-idle-timer secs (and (given repeat) 0) #t f args))
(define (cancel-timer t)
  (unless (timer? t) (raise-argument-error 'cancel-timer "timerp" t))
  (api:run-command "timer-cancel" (timer-handler t))
  (api:remove-hook 'timer-event-handler (timer-function t))
  #f)

;; ----- builds, location lists and a document's files (decision 0191) ----------------------
;;
;; Each is a native command of the core's (core/src/lisp_library.rs), run with `run-command`
;; and answering a value: a guarded package is held there to its own runs, lists and
;; buffers, and to the files the owner granted it.

;; The location lists and runs of the code that runs now are its package's.
(define (library-owner) (or (current-package) "edom"))

(define (library-buffer who buffer)
  (cond [(not (given buffer)) (current-buffer-id)]
        [(or (exact-nonnegative-integer? buffer) (string? buffer)) buffer]
        [else (raise-argument-error who "a buffer's id or name" buffer)]))

;; (compilation-start PROGRAM ARGS #:name NAME ...): run PROGRAM with ARGS as a job of the
;; core's, what it prints kept (its last CAP characters) and shown in the buffer NAME (made
;; now with #:show? #t, the default, else by compilation-show), Emacs's compilation-start
;; for a program rather than a shell command. #:directory is where it runs, #:code-from the
;; directory whose code it runs (the core refuses one the owner does not trust),
;; #:timeout the seconds it may take, #:progress what the mode line says while it runs,
;; #:streams 'merged (standard output and error as they come) or 'output-then-error.
;; #:on-exit F is called once it has ended, in a run of its own as a hook's function is,
;; with a property list: (:code N :timed-out B :cancelled B :failed MESSAGE :not-found B),
;; :code nil for a signal, :failed nil unless it could not start. A run of NAME before it is
;; stopped. Answers #t; nothing waits for the program (invariant 5).
(define (compilation-start program args
                           #:name [name "*compilation*"]
                           #:directory [directory #f]
                           #:code-from [code-from #f]
                           #:timeout [timeout #f]
                           #:cap [cap #f]
                           #:progress [progress #f]
                           #:show? [show? #t]
                           #:streams [streams 'merged]
                           #:on-exit [on-exit #f])
  (check-string 'compilation-start "PROGRAM" program)
  (unless (and (list? args) (andmap string? args))
    (raise-argument-error 'compilation-start "a list of strings" args))
  (check-string 'compilation-start "#:name" name)
  (unless (memq streams '(merged output-then-error))
    (raise-argument-error 'compilation-start "'merged or 'output-then-error" streams))
  (define (dir-or-nil who v)
    (cond [(not (given v)) '()]
          [(string? v) (lib:expand-file-name v)]
          [else (raise-argument-error 'compilation-start (format "~a, a directory" who) v)]))
  (define handler
    (and (given on-exit)
         (let ()
           (unless (procedure? on-exit) (raise-argument-error 'compilation-start "a function" on-exit))
           (define (run code timed-out cancelled failed not-found)
             (api:remove-hook 'compilation-handle-exit run)
             (on-exit (list ':code (if (null? code) '() code) ':timed-out (true? timed-out)
                            ':cancelled (true? cancelled) ':failed (if (null? failed) '() failed)
                            ':not-found (true? not-found))))
           (api:add-hook 'compilation-handle-exit run)
           (define entry (for/first ([h (in-list (recorded-hooks))] #:when (eq? (hook-entry-proc h) run)) h))
           (cons run (hook-entry-id entry)))))
  (with-handlers ([(lambda (e) (and handler (not (exn:break? e))))
                   (lambda (e) (api:remove-hook 'compilation-handle-exit (car handler)) (raise e))])
    (api:run-command "compilation-run" name program args (dir-or-nil "#:directory" directory)
                     (dir-or-nil "#:code-from" code-from)
                     (if (given timeout) timeout '()) (if (given cap) cap '())
                     (if (given progress) progress '()) (true? show?) (symbol->string streams)
                     (if handler (cdr handler) '())))
  #t)

;; (compilation-kill NAME): stop the run of NAME; whether one ran.
(define (compilation-kill name)
  (check-string 'compilation-kill "NAME" name)
  (true? (api:run-command "compilation-kill" name)))
;; (compilation-show NAME): the buffer of NAME's run, made if it is not there (read-only, in
;; the current workspace), with what the run printed. Its id.
(define (compilation-show name)
  (check-string 'compilation-show "NAME" name)
  (api:run-command "compilation-show" name))

;; (compilation-output NAME): what NAME's run has printed (a string), for code that reads it
;; itself: no buffer is made.
(define (compilation-output name)
  (check-string 'compilation-output "NAME" name)
  (api:run-command "compilation-output" name))

;; (next-error-set-locations LOCATIONS): make LOCATIONS the package's location list, the one
;; the core's next-error (M-g n) goes through next: each (FILE LINE SEVERITY MESSAGE), FILE
;; absolute or nil, LINE from 1 or nil, SEVERITY 'error, 'warning or 'info. Visiting starts
;; again from the first. A list with errors visits only its errors.
(define (next-error-set-locations locations)
  (unless (list? locations) (raise-argument-error 'next-error-set-locations "a list" locations))
  (define items
    (for/list ([l (in-list locations)])
      (match l
        [(list file line severity message)
         (list (if (given file) file '()) (if (given line) line '())
               (if (symbol? severity) (symbol->string severity) severity) message)]
        [_ (raise-argument-error 'next-error-set-locations "(FILE LINE SEVERITY MESSAGE)" l)])))
  (api:run-command "next-error-set-locations" (library-owner) items)
  #t)
(define (next-error-clear-locations)
  (api:run-command "next-error-clear-locations" (library-owner))
  #t)
;; Whether the package has a location list (an empty one too).
(define (next-error-locations-p)
  (true? (api:run-command "next-error-locations-p" (library-owner))))
;; (next-error-next-location [BACKWARD]): visit the location after the one visited last
;; (before it, BACKWARD), opening its file and saying its message: its index, or nil past
;; the last.
(define (next-error-next-location [backward #f])
  (define n (api:run-command "next-error-next-location" (library-owner) (true? backward)))
  (if (exact-nonnegative-integer? n) n '()))
;; (next-error-goto-location N): visit location N (from 0) and make it the one visited last.
(define (next-error-goto-location n)
  (unless (exact-nonnegative-integer? n)
    (raise-argument-error 'next-error-goto-location "an index from 0" n))
  (api:run-command "next-error-goto-location" (library-owner) n)
  #t)
;; (next-error-list-buffer NAME MODE LINES): the read-only buffer NAME (made if it is not
;; there, in the current workspace), in MODE (compilation-mode or a mode derived from it),
;; holding LINES, each (TEXT INDEX): RET on a line visits location INDEX of the package's
;; list (compile-goto-error); INDEX nil for none. Its id. Only a buffer this made for the
;; package is written again.
(define (next-error-list-buffer name mode lines)
  (check-string 'next-error-list-buffer "NAME" name)
  (unless (symbol? mode) (raise-argument-error 'next-error-list-buffer "a mode's name" mode))
  (define items
    (for/list ([l (in-list lines)])
      (match l
        [(list (? string? text) index) (list text (if (exact-nonnegative-integer? index) index '()))]
        [_ (raise-argument-error 'next-error-list-buffer "(TEXT INDEX)" l)])))
  (api:run-command "next-error-list-buffer" (library-owner) name (symbol->string mode) items))

;; (file-local-variables-alist [BUFFER]): what the buffer's text says of itself as Emacs's
;; hack-local-variables reads it (the first line's -*- -*- and the Local Variables: block),
;; ((NAME . VALUE) ...) in order, the later of a name given twice winning in `assq`'s
;; reverse; values are data, never evaluated: t is #t and nil '().
(define (file-local-variables-alist [buffer #f])
  (define (decode v)
    (match v
      [(list "sym" "t") #t]
      [(list "sym" "nil") '()]
      [(list "sym" s) (string->symbol s)]
      [(list "str" s) s]
      [(list "int" n) n]
      [(list "char" n) (integer->char n)]
      [(list "list" items ...) (map decode items)]
      [(list "dotted" tail items ...)
       (let loop ([xs (map decode items)]) (if (null? xs) (decode tail) (cons (car xs) (loop (cdr xs)))))]
      [(list "vector" items ...) (list->vector (map decode items))]
      [_ '()]))
  (for/list ([entry (in-list (api:run-command "file-local-variables-alist"
                                              (library-buffer 'file-local-variables-alist buffer)))])
    (cons (string->symbol (car entry)) (decode (cadr entry)))))

;; (buffer-file-name [BUFFER]): the file the buffer visits on this machine, or #f.
(define (buffer-file-name [buffer #f])
  (define f (api:run-command "buffer-file-name" (library-buffer 'buffer-file-name buffer)))
  (and (string? f) f))
;; (buffer-modified-p [BUFFER]): whether it has changes not saved.
(define (buffer-modified-p [buffer #f])
  (true? (api:run-command "buffer-modified-p" (library-buffer 'buffer-modified-p buffer))))
;; (get-file-buffer FILE): the buffer that visits FILE (a PDF's view among them), or #f.
(define (get-file-buffer file)
  (check-string 'get-file-buffer "FILE" file)
  (define b (api:run-command "get-file-buffer" (lib:expand-file-name file)))
  (and (exact-nonnegative-integer? b) b))
;; (find-file-noselect FILE): the buffer that visits FILE, made if there is none, shown
;; nowhere. A package reads only files the owner granted it.
(define (find-file-noselect file)
  (check-string 'find-file-noselect "FILE" file)
  (api:run-command "find-file-noselect" (lib:expand-file-name file)))
;; (file-truename FILE): FILE with its links followed as far as it exists, as trust resolves
;; it; `~/` is the owner's home.
(define (file-truename file)
  (check-string 'file-truename "FILE" file)
  (api:run-command "file-truename"
                   (if (or (equal? file "~") (string-prefix? file "~/")) file (lib:expand-file-name file))))
;; (executable-find COMMAND [REMOTE]): the absolute file name of the program COMMAND on
;; exec-path, as a program started from the current buffer would be looked for (its
;; project's environment, then the places programs are installed), or #f. Runs nothing:
;; running it still needs the package's process power. REMOTE is not supported: a program
;; is looked for on this machine.
(define (executable-find command [remote #f])
  (check-string 'executable-find "COMMAND" command)
  (define found (api:run-command "executable-find" command))
  (and (string? found) found))
;; (project-current [MAYBE-PROMPT DIRECTORY]): the project DIRECTORY (the current buffer's
;; file's directory without one) is in, or #f. edom's project is its root directory, which
;; (project-root PROJECT) answers. MAYBE-PROMPT is not supported: nothing is asked.
(define (project-current [maybe-prompt #f] [directory #f])
  (define dir (cond [(given directory) (lib:expand-file-name directory)]
                    [(buffer-file-name) => lib:file-name-directory]
                    [else #f]))
  (and dir
       (let ([root (api:run-command "project-current" (lib:directory-file-name dir))])
         (and (string? root) (lib:file-name-as-directory root)))))
(define (project-root project)
  (unless (string? project) (raise-argument-error 'project-root "a project" project))
  project)

;; (trusted-or-ask DIRECTORY REASON [WHAT]): whether code from DIRECTORY may run; if not, the
;; owner is asked once whether to trust it, told REASON (a package's said as its own), and
;; this answers #f now: never waits. With WHAT a refusal signals the core's error instead,
;; "DIR is not trusted, so WHAT does not run there (M-x trust-directory)".
(define (trusted-or-ask directory reason [what #f])
  (check-string 'trusted-or-ask "DIRECTORY" directory)
  (check-string 'trusted-or-ask "REASON" reason)
  (when (given what) (check-string 'trusted-or-ask "WHAT" what))
  (true? (api:run-command "trusted-or-ask" (lib:expand-file-name directory) reason
                          (if (given what) what '()))))

;; (display-buffer BUFFER [ACTION]): show BUFFER in another window of the current workspace
;; (the one that shows it already, if any), the selected window staying selected, as Emacs's
;; display-buffer with its default action. ACTION is not supported yet. (pop-to-buffer
;; BUFFER): the same, and select it.
;; With #:beside, a buffer, as the Agda mode shows its information: at the right of that
;; buffer's window, in its workspace, whichever is on screen.
(define (display-buffer buffer [action #f] #:beside [beside #f])
  (if beside
      (api:run-command "display-buffer" (library-buffer 'display-buffer buffer) #f
                       (library-buffer 'display-buffer beside))
      (api:run-command "display-buffer" (library-buffer 'display-buffer buffer) #f))
  #t)
(define (pop-to-buffer buffer)
  (api:run-command "display-buffer" (library-buffer 'pop-to-buffer buffer) #t)
  #t)
;; (pdf-sync-forward BUFFER FILE LINE): put PDF buffer BUFFER's cursor where LINE (from 1) of
;; source FILE made it, SyncTeX's forward search (spec/web/pdf.md#R126); it waits for pages
;; still arriving by itself.
(define (pdf-sync-forward buffer file line)
  (check-string 'pdf-sync-forward "FILE" file)
  (unless (exact-positive-integer? line) (raise-argument-error 'pdf-sync-forward "a line, from 1" line))
  (api:run-command "pdf-sync-forward" (library-buffer 'pdf-sync-forward buffer)
                   (lib:expand-file-name file) line)
  #t)

;; (string-search NEEDLE HAYSTACK [START]): where NEEDLE first is in HAYSTACK from START, or
;; nil; case is never folded and the match data is not set (Emacs 28's).
(define (string-search needle haystack [start #f])
  (check-string 'string-search "NEEDLE" needle)
  (check-string 'string-search "HAYSTACK" haystack)
  (define from (if (given start) start 0))
  (unless (and (exact-nonnegative-integer? from) (<= from (string-length haystack)))
    (raise-arguments-error 'string-search "args out of range" "start" from))
  (define n (string-length needle))
  (define last (- (string-length haystack) n))
  (let loop ([i from])
    (cond [(> i last) '()]
          [(let check ([j 0])
             (or (= j n) (and (char=? (string-ref haystack (+ i j)) (string-ref needle j))
                              (check (add1 j)))))
           i]
          [else (loop (add1 i))])))

;; (plist-get PLIST PROP): the value after PROP in the property list PLIST, or nil (Emacs's,
;; compared with eq?).
(define (plist-get plist prop)
  (let loop ([l plist])
    (cond [(or (null? l) (not (pair? l)) (null? (cdr l))) '()]
          [(eq? (car l) prop) (cadr l)]
          [else (loop (cddr l))])))

;; ---------------------------------------------------------------------------------------------
;; Buffer API
;;
;; Positions are 1-based, as Emacs's (decision 0130): the first character is at 1, and
;; `(point-max)` is one more than the buffer's length. runtime/api.rkt counts from 0, so each
;; function converts where it meets it: `(off P)` is the runtime's offset of position P,
;; `(pos O)` the position of offset O.

(define (pos offset) (add1 offset))
(define (off position) (sub1 position))

(define (check-position who v)
  (unless (exact-positive-integer? v)
    (raise-argument-error who "a position (an exact positive integer, 1 the buffer's start)" v)))

;; Position V, which must be in the buffer: Emacs's args-out-of-range otherwise.
(define (check-in-buffer who v)
  (check-position who v)
  (unless (<= v (point-max))
    (raise-arguments-error who "args out of range" "position" v
                           "point-min" 1 "point-max" (point-max))))

;; The position of point.
(define (point) (pos (buffer-point)))

;; The first position of the buffer: always 1.
(define (point-min) 1)

;; The position after the last character.
(define (point-max) (pos (buffer-point-max)))

;; Move point to POS, kept within the buffer as Emacs's `goto-char` does. Returns POS.
(define (goto-char p)
  (check-position 'goto-char p)
  (buffer-set-point! (off (min p (point-max))))
  p)

;; Insert the strings (or characters) at point. Point ends up after the inserted text.
(define (insert . strings)
  (define text
    (apply string-append
           (for/list ([s (in-list strings)])
             (cond [(string? s) s]
                   [(char? s) (string s)]
                   [else (raise-argument-error 'insert "a string or a character" s)]))))
  (unless (string=? text "")
    (buffer-insert! (buffer-point) text)))

;; Delete the text between the two positions, given in either order.
(define (delete-region a b)
  (check-in-buffer 'delete-region a)
  (check-in-buffer 'delete-region b)
  (unless (= a b)
    (buffer-delete! (off (min a b)) (off (max a b)))))

;; The text between the two positions, given in either order.
(define (buffer-substring a b)
  (check-in-buffer 'buffer-substring a)
  (check-in-buffer 'buffer-substring b)
  (if (= a b)
      ""
      (api:buffer-substring (off (min a b)) (off (max a b)))))

;; The character at P (default: point), or #f at the end of the buffer and outside it.
(define (char-after [p (point)])
  (check-position 'char-after p)
  (and (< p (point-max)) (buffer-char-after (off p))))

;; The character before P (default: point), or #f at the start of the buffer.
(define (char-before [p (point)])
  (check-position 'char-before p)
  (and (> p 1) (<= p (point-max)) (buffer-char-after (off (sub1 p)))))

;; (get-text-property POS PROP): the value of text property PROP (a symbol or a string)
;; at POS, or #f, Emacs's.
(define (get-text-property p prop)
  (check-in-buffer 'get-text-property p)
  (buffer-text-property (off p) (property-name 'get-text-property prop)))

(define (property-name who prop)
  (cond [(symbol? prop) (symbol->string prop)]
        [(string? prop) prop]
        [else (raise-argument-error who "a property's name, a symbol" prop)]))

;; The tree position of POS, `(NODE . OFFSET)`; the position of a tree position, or #f
;; when it is not in this buffer. A node's offset counts from 0: it is the tree's.
(define (buffer-position-at p)
  (check-in-buffer 'buffer-position-at p)
  (api:buffer-position-at (off p)))
(define (buffer-offset-of node offset)
  (define o (api:buffer-offset-of node offset))
  (and o (pos o)))

;; Where an element's text starts in the buffer, or #f.
(define (element-start e)
  (define o (api:element-start e))
  (and o (pos o)))

;; Word constituents: letters and digits.
;; Letters, digits and combining marks, as elisp-lite's syntax table has them.
(define (word-char? c)
  (or (char-alphabetic? c) (char-numeric? c) (and (memq (char-general-category c) '(mn mc me)) #t)))

;; Scanning reads the buffer through a window of text around the starting position, fetched
;; with one query and extended (doubling each time) only if the scan leaves it. A scan near its
;; starting position therefore costs two round trips: point-max, unless already known, and one
;; substring. Offsets here are the runtime's, from 0.
(define window-radius 128)

;; Returns `char-at`, which maps an offset to its character or #f outside the buffer, and
;; `slice`, which returns the text of a range the scan has already visited.
(define (open-window o)
  (define limit (buffer-point-max))
  (define lo (max 0 (- (min o limit) window-radius)))
  (define hi (min limit (+ o window-radius)))
  (define text (if (< lo hi) (api:buffer-substring lo hi) ""))
  (define step (* 2 window-radius))
  (define (char-at i)
    (cond
      [(or (< i 0) (>= i limit)) #f]
      [(< i lo)
       (define new-lo (max 0 (min i (- lo step))))
       (set! text (string-append (api:buffer-substring new-lo lo) text))
       (set! lo new-lo)
       (set! step (* 2 step))
       (char-at i)]
      [(>= i hi)
       (define new-hi (min limit (max (add1 i) (+ hi step))))
       (set! text (string-append text (api:buffer-substring hi new-hi)))
       (set! hi new-hi)
       (set! step (* 2 step))
       (char-at i)]
      [else (string-ref text (- i lo))]))
  (define (slice start end) (substring text (- start lo) (- end lo)))
  (values char-at slice))

(define (truthy? v) (and v (not (null? v))))

;; The first position at or after P (default: point) whose character does not satisfy
;; PRED, or point-max.
(define (scan-forward pred [p (point)])
  (check-in-buffer 'scan-forward p)
  (define-values (char-at slice) (open-window (off p)))
  (let loop ([i (off p)])
    (define c (char-at i))
    (if (and c (truthy? (pred c))) (loop (add1 i)) (pos i))))

;; The smallest position at or before P (default: point) such that every character between
;; it and P satisfies PRED.
(define (scan-backward pred [p (point)])
  (check-in-buffer 'scan-backward p)
  (define-values (char-at slice) (open-window (off p)))
  (let loop ([i (off p)])
    (define c (char-at (sub1 i)))
    (if (and c (truthy? (pred c))) (loop (sub1 i)) (pos i))))

;; The word at P (default: point) as (list START END TEXT), or #f if there is none.
;; A word is a maximal run of `word-char?` characters. If P is inside a word or right after
;; one, that word; otherwise the next word after P.
(define (word-at [p (point)])
  (check-in-buffer 'word-at p)
  (define o (off p))
  (define-values (char-at slice) (open-window o))
  (define (word? i)
    (define c (char-at i))
    (and c (word-char? c)))
  (define anchor
    (if (or (word? o) (word? (sub1 o)))
        o
        (let loop ([i o])
          (cond
            [(not (char-at i)) #f]
            [(word? i) i]
            [else (loop (add1 i))]))))
  (and anchor
       (let ([start (let loop ([i anchor]) (if (word? (sub1 i)) (loop (sub1 i)) i))]
             [end (let loop ([i anchor]) (if (word? i) (loop (add1 i)) i))])
         (list (pos start) (pos end) (slice start end)))))

;; ---------------------------------------------------------------------------------------------
;; Keyboard macros (decision 0173, spec/input/kmacro.md R121)
;;
;; The core records and plays; these are Emacs's names for its commands. Keys are a string
;; as `kbd` reads it: words separated by blanks, each a key by name (`C-a`, `RET`, `<f3>`)
;; or plain characters typed one by one (`hello`). A playback runs after the command that
;; asks for it, as the core's keys do, not inside it as Emacs's `execute-kbd-macro` does.

;; (kbd "C-x e"): the keys, as edom writes keys everywhere (`keymap-set` takes the same).
(define (kbd keys)
  (unless (string? keys) (raise-argument-error 'kbd "string?" keys))
  (string-join (string-split keys) " "))

;; (start-kbd-macro [APPEND]): record the keys typed next; APPEND true adds to the last
;; macro without playing it first.
(define (start-kbd-macro [append? #f])
  (if append?
      (api:run-command "start-kbd-macro" #t)
      (api:run-command "start-kbd-macro"))
  (void))

;; (end-kbd-macro [REPEAT]): end the recording; REPEAT N plays it N - 1 times more.
(define (end-kbd-macro [repeat #f])
  (if (exact-integer? repeat)
      (api:run-command "end-kbd-macro" repeat)
      (api:run-command "end-kbd-macro"))
  (void))

;; (execute-kbd-macro KEYS [COUNT]): play KEYS (or the macro of that name, a symbol) COUNT
;; times; 0 until it stops.
(define (execute-kbd-macro keys [count 1])
  (define text (if (symbol? keys) (symbol->string keys) keys))
  (unless (string? text) (raise-argument-error 'execute-kbd-macro "(or/c string? symbol?)" keys))
  (unless (exact-nonnegative-integer? count)
    (raise-argument-error 'execute-kbd-macro "exact-nonnegative-integer?" count))
  ;; A symbol names a macro; a string is keys (spec/input/kmacro.md D14).
  (if (symbol? keys)
      (api:run-command "execute-kbd-macro" text count #t)
      (api:run-command "execute-kbd-macro" text count))
  (void))

;; (evil-set-register REGISTER TEXT): set evil's register (a character, or a string of
;; one) to TEXT, lines when it ends with a line break; an upper-case letter appends.
(define (evil-set-register register text)
  (define name
    (cond [(char? register) (string register)]
          [(and (string? register) (= (string-length register) 1)) register]
          [else (raise-argument-error 'evil-set-register "(or/c char? string?)" register)]))
  (unless (string? text) (raise-argument-error 'evil-set-register "string?" text))
  (api:run-command "evil-set-register" name text)
  (void))

;; (call-last-kbd-macro [COUNT]): play the last macro.
(define (call-last-kbd-macro [count 1])
  (run-command 'call-last-kbd-macro #:prefix-arg count)
  (void))

;; (name-last-kbd-macro 'NAME): the last macro as a command NAME.
(define (name-last-kbd-macro name)
  (unless (symbol? name) (raise-argument-error 'name-last-kbd-macro "symbol?" name))
  (api:run-command "name-last-kbd-macro" (symbol->string name))
  (void))

;; (insert-kbd-macro 'NAME): insert at point the form that defines macro NAME again.
(define (insert-kbd-macro [name #f])
  (api:run-command "insert-kbd-macro" (if name (symbol->string name) ""))
  (void))

;; (define-kbd-macro NAME "KEYS"): a command NAME that plays KEYS, as `insert-kbd-macro`
;; writes it for an init file; defining it again replaces it.
(define-syntax (define-kbd-macro stx)
  (syntax-case stx ()
    [(_ name keys)
     (identifier? #'name)
     #'(begin
         (unless (string? keys) (raise-argument-error 'define-kbd-macro "string?" keys))
         (api:run-command "define-kbd-macro" (symbol->string 'name) keys)
         (void))]))
