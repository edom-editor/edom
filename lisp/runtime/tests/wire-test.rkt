#lang racket/base
;; Tests for wire.rkt: the subset, the writer, the hardened reader, framing and messages.

(require rackunit
         racket/port
         "../wire.rkt")

(define (roundtrip datum)
  (wire-string->datum (datum->wire-string datum)))

(define (frame-of text)
  (define payload (string->bytes/utf-8 text))
  (bytes-append (integer->integer-bytes (bytes-length payload) 4 #f #t) payload))

(define (read-frame-from bytes) (read-frame (open-input-bytes bytes)))

;; ---------------------------------------------------------------------------------------------
;; Writer

(test-case "atoms and lists are written as in section 3"
  (check-equal? (datum->wire-string 42) "42")
  (check-equal? (datum->wire-string -7) "-7")
  (check-equal? (datum->wire-string #t) "#t")
  (check-equal? (datum->wire-string #f) "#f")
  (check-equal? (datum->wire-string 'set-point) "set-point")
  (check-equal? (datum->wire-string "hi") "\"hi\"")
  (check-equal? (datum->wire-string '()) "()")
  (check-equal? (datum->wire-string '(a (b 1) "c" #f ())) "(a (b 1) \"c\" #f ())"))

(test-case "string escapes match the Rust writer byte for byte"
  ;; protocol/src/sexp.rs: writer_escapes_control_characters_with_eight_digits
  (check-equal? (datum->wire-string "a\u0001b\u007F") "\"a\\U00000001b\\U0000007F\"")
  (check-equal? (datum->wire-string "q\"\\\n") "\"q\\\"\\\\\\n\"")
  (check-equal? (datum->wire-string "\t\r") "\"\\t\\r\"")
  (check-equal? (datum->wire-string "\u0000\a\b\v\f\e\u001F")
                (string-append "\""
                               "\\U00000000\\U00000007\\U00000008\\U0000000B\\U0000000C\\U0000001B"
                               "\\U0000001F\""))
  ;; Everything else is raw UTF-8, including non-BMP and non-graphic characters.
  (check-equal? (datum->wire-string "λ → 😀 \u0080\u2028\uFEFF\U10FFFF")
                "\"λ → 😀 \u0080\u2028\uFEFF\U10FFFF\""))

(test-case "strings survive a round trip"
  (for ([s (list ""
                 "plain"
                 "quote \" backslash \\ both \\\""
                 "line\nbreak\ttab\rreturn"
                 "\u0000\u0001\u0002\a\b\v\f\e\u001F\u007F"
                 ;; An escape followed by a hex digit must not swallow it.
                 "\u00011f"
                 "\u007Fabc"
                 "λ → 😀 🧑‍🚀 \U10FFFF \uE000 \u0080 \u2028 \u2029 \uFEFF \u200B"
                 "ends with backslash \\"
                 "(not a list) #t ; ' ` , | [ ] { }")])
    (check-equal? (roundtrip s) s)
    (check-equal? (roundtrip (list 'insert 0 s)) (list 'insert 0 s)))
  ;; Every character below U+0100, alone and followed by a hex digit.
  (for ([i (in-range 0 #x100)])
    (define s (string (integer->char i) #\a #\0))
    (check-equal? (roundtrip s) s)))

(test-case "integers at the edges of the signed 64-bit range"
  (define lo (- (expt 2 63)))
  (define hi (sub1 (expt 2 63)))
  (check-equal? (datum->wire-string lo) "-9223372036854775808")
  (check-equal? (roundtrip lo) lo)
  (check-equal? (roundtrip hi) hi)
  (check-exn exn:fail:wire? (lambda () (datum->wire-string (add1 hi))))
  (check-exn exn:fail:wire? (lambda () (datum->wire-string (sub1 lo)))))

(test-case "data outside the subset cannot be sent"
  (for ([bad (list 1.5
                   1/2
                   +inf.0
                   'Foo
                   'a_b
                   '|1a|
                   '|a b|
                   (string->symbol "")
                   '#:keyword
                   #\a
                   #"bytes"
                   (vector 1 2)
                   (box 1)
                   (cons 1 2)
                   '(a b . c)
                   (hash 'a 1)
                   (void)
                   (list 'ok (list "nested" 2.0)))])
    (check-false (wire-datum? bad) (format "~e" bad))
    (check-exn exn:fail:wire? (lambda () (datum->wire-string bad)) (format "~e" bad))
    (check-exn exn:fail:wire? (lambda () (frame-bytes bad)) (format "~e" bad))))

(test-case "values are data without symbols"
  (check-true (wire-value? '(1 "a" #t (() -2))))
  (check-false (wire-value? 'sym))
  (check-false (wire-value? '(1 sym)))
  (check-false (wire-value? 1.0)))

;; ---------------------------------------------------------------------------------------------
;; Reader

(test-case "parses what the Rust tests parse"
  ;; protocol/src/sexp.rs: parses_atoms, parses_nested_lists,
  ;; adjacent_tokens_need_no_whitespace_around_parens_and_strings
  (check-equal? (wire-string->datum "42") 42)
  (check-equal? (wire-string->datum "-7") -7)
  (check-equal? (wire-string->datum "#t") #t)
  (check-equal? (wire-string->datum "#f") #f)
  (check-equal? (wire-string->datum "set-point") 'set-point)
  (check-equal? (wire-string->datum "\"hi\"") "hi")
  (check-equal? (wire-string->datum " ( ) ") '())
  (check-equal? (wire-string->datum "(ops (id 3) (list (insert 0 \"a b\")))")
                '(ops (id 3) (list (insert 0 "a b"))))
  (check-equal? (wire-string->datum "(a\"b\"(c)1)") '(a "b" (c) 1))
  (check-equal? (wire-string->datum "\n\t (x1-y  #t\n#f) \n") '(x1-y #t #f)))

(test-case "accepts every escape of section 3"
  ;; protocol/src/sexp.rs: accepts_racket_write_escapes
  (check-equal?
   (wire-string->datum "\"a\\\\b\\\"c\\n\\t\\r\\a\\b\\v\\f\\e\\u3bb\\u03BBx\\U0001F600\\U1F600!\"")
   "a\\b\"c\n\t\r\a\b\v\f\eλλx😀😀!")
  ;; What the Rust writer produces for control characters.
  (check-equal? (wire-string->datum "\"a\\U00000001b\\U0000007F\"") "a\u0001b\u007F")
  (check-equal? (wire-string->datum "\"\\U000000011f\"") "\u00011f"))

(test-case "accepts what Racket's own write produces for strings"
  (for ([s (list "a\u0000\u0001\a\e\u007F\u0080λ😀\"\\\n\u2028\uFEFF\uE000\U10FFFF\u0378\u00A0\u200B")])
    (check-equal? (wire-string->datum (with-output-to-string (lambda () (write s)))) s)))

(test-case "rejects what the Rust reader rejects"
  ;; protocol/src/sexp.rs: rejects_malformed_input
  (for ([bad (list ""
                   "("
                   ")"
                   "(a"
                   "\"abc"
                   "\"\\q\""
                   "#x"
                   "#true"
                   "1 2"
                   "Foo"
                   "1a"
                   "a_b"
                   "9223372036854775808"
                   "\"\\uD800\""
                   "'a"
                   "(a . b)"
                   "1.5")])
    (check-exn exn:fail:wire? (lambda () (wire-string->datum bad)) (format "~s" bad))))

(test-case "rejects Racket syntax outside the subset"
  (for ([bad (list "#reader racket/base 1"
                   "#lang racket/base"
                   "#!/bin/sh"
                   "#0=(a . #0#)"
                   "#0=(a #0#)"
                   "(#1=\"x\" #1#)"
                   "#(1 2)"
                   "#3(1 2)"
                   "#&1"
                   "#hash((a . 1))"
                   "#hasheq()"
                   "#s(point 1 2)"
                   "#\"bytes\""
                   "#\\a"
                   "#:keyword"
                   "#rx\"a\""
                   "#px\"a\""
                   "#;1 2"
                   "#;(a) (b)"
                   "; comment\n1"
                   "1 ; comment"
                   "#| block |# 1"
                   "[a]"
                   "{a}"
                   "(a]"
                   "|a b|"
                   "a|b|"
                   "a\\ b"
                   "\\a"
                   "+5"
                   "(+ 1 2)"
                   "1/2"
                   "1e3"
                   "1E3"
                   "1#"
                   "#e1.5"
                   "#x10"
                   "#b101"
                   "#i1"
                   "+inf.0"
                   "-inf.0"
                   "-nan.0"
                   "1."
                   ".5"
                   "-"
                   "--1"
                   "-a"
                   "`a"
                   ",a"
                   ",@a"
                   "#'a"
                   "#`a"
                   "#%app"
                   "#T"
                   "#F"
                   "#false"
                   "#t#f"
                   "a#t"
                   "#ta"
                   "#"
                   "(a #)"
                   "A"
                   "λ"
                   "a.b"
                   "a/b"
                   "a+b"
                   "nil?"
                   "(a b"
                   "a)"
                   "(a))"
                   "\"a\" \"b\""
                   "\"unterminated\\\"")])
    (check-exn exn:fail:wire? (lambda () (wire-string->datum bad)) (format "~s" bad))))

(test-case "a hostile payload cannot run a reader extension or code"
  ;; With read-accept-reader on, these would load a module while reading.
  (for ([bad (list "#reader(lib \"racket/base\") 1"
                   "#reader\"/nonexistent/evil.rkt\" 1"
                   "(insert 0 #reader racket/base \"x\")"
                   "#lang reader \"/nonexistent/evil.rkt\"")])
    (check-exn exn:fail:wire? (lambda () (wire-string->datum bad)) bad)))

(test-case "the reader configuration does not leak"
  (check-exn exn:fail:wire? (lambda () (wire-string->datum "'a")))
  (check-equal? (read (open-input-string "'a")) ''a)
  (check-equal? (read (open-input-string "#(1 2)")) #(1 2)))

(test-case "nesting is limited as in the Rust reader"
  ;; protocol/src/sexp.rs: MAX_DEPTH = 128, rejects_excessive_nesting
  (define (nested n) (string-append (make-string n #\() (make-string n #\))))
  (check-not-exn (lambda () (wire-string->datum (nested 129))))
  (check-exn exn:fail:wire? (lambda () (wire-string->datum (nested 130))))
  (check-exn exn:fail:wire? (lambda () (wire-string->datum (nested 100000))))
  ;; Unbalanced floods are rejected without reading them.
  (check-exn exn:fail:wire? (lambda () (wire-string->datum (make-string 1000000 #\())))
  ;; Parentheses inside strings do not count.
  (define s (make-string 500 #\())
  (check-equal? (wire-string->datum (format "(a ~s)" s)) (list 'a s))
  (check-equal? (wire-string->datum (format "(a \"\\\"~a\")" s)) (list 'a (string-append "\"" s)))
  ;; The writer refuses what the reader would refuse.
  (define (nest n) (for/fold ([v '()]) ([i (in-range n)]) (list v)))
  (check-not-exn (lambda () (roundtrip (nest 128))))
  (check-exn exn:fail:wire? (lambda () (datum->wire-string (nest 129)))))

;; ---------------------------------------------------------------------------------------------
;; Framing

(test-case "the header is the big-endian byte length"
  ;; protocol/src/frame.rs: header_is_big_endian_byte_length
  (check-equal? (frame-bytes "λ") (bytes-append (bytes 0 0 0 4) (string->bytes/utf-8 "\"λ\"")))
  (check-equal? (frame-bytes '(ready)) (bytes-append (bytes 0 0 0 7) #"(ready)")))

(test-case "frames round trip through a port"
  ;; protocol/src/frame.rs: roundtrips_several_frames
  (define data (list '(ready) "λ" -1 '(insert 0 "😀\n")))
  (define-values (in out) (make-pipe))
  (for ([d data]) (write-frame d out))
  (close-output-port out)
  (for ([d data]) (check-equal? (read-frame in) d))
  (check-true (eof-object? (read-frame in))))

(test-case "truncated frames are errors, a clean close is eof"
  ;; protocol/src/frame.rs: truncated_frames_are_io_errors
  (define wire (frame-bytes "hello"))
  (check-true (eof-object? (read-frame-from #"")))
  (for ([cut '(1 2 3 4 6 10)])
    (check-exn exn:fail:wire? (lambda () (read-frame-from (subbytes wire 0 cut))) (format "cut ~a" cut))))

(test-case "oversized frames are rejected without reading the payload"
  ;; protocol/src/frame.rs: oversized_length_is_rejected_without_allocating
  (check-exn exn:fail:wire? (lambda () (read-frame-from (bytes 255 255 255 255))))
  (check-exn exn:fail:wire?
             (lambda ()
               (read-frame-from (integer->integer-bytes (add1 max-frame-length) 4 #f #t))))
  (check-exn exn:fail:wire?
             (lambda () (frame-bytes (make-string (add1 max-frame-length) #\a)))))

(test-case "a payload of exactly the maximum length is accepted"
  (define s (make-string (- max-frame-length 2) #\a))
  (define frame (frame-bytes s))
  (check-equal? (bytes-length frame) (+ 4 max-frame-length))
  (check-equal? (string-length (read-frame-from frame)) (string-length s)))

(test-case "bad payloads are rejected"
  ;; protocol/src/frame.rs: bad_payloads_are_rejected
  (check-exn exn:fail:wire? (lambda () (read-frame-from (bytes 0 0 0 2 #xff #xfe))))
  (check-exn exn:fail:wire? (lambda () (read-frame-from (bytes 0 0 0 1 40))))
  (check-exn exn:fail:wire? (lambda () (read-frame-from (bytes 0 0 0 0))))
  (check-exn exn:fail:wire? (lambda () (read-frame-from (frame-of "   "))))
  ;; Overlong encoding and a UTF-8 encoded surrogate.
  (check-exn exn:fail:wire? (lambda () (read-frame-from (bytes 0 0 0 4 34 #xc0 #x80 34))))
  (check-exn exn:fail:wire? (lambda () (read-frame-from (bytes 0 0 0 5 34 #xed #xa0 #x80 34))))
  (check-exn exn:fail:wire? (lambda () (read-frame-from (frame-of "(ready) (ready)"))))
  (check-exn exn:fail:wire? (lambda () (read-frame-from (frame-of "#reader racket/base 1")))))

;; ---------------------------------------------------------------------------------------------
;; Messages: byte-exact encodings. Each expected string is what the Rust encoder prints for the
;; same message (`lisp_samples` in protocol/src/message.rs, `to_sexp().to_string()`).

(test-case "Lisp -> core messages encode exactly as the Rust crate encodes them"
  (define (text datum) (datum->wire-string datum))
  (check-equal? (text (hello-message "racket-cs 9.3"))
                "(hello (protocol 29) (runtime \"racket-cs 9.3\"))")
  (check-equal? (text (package-loaded-message "foo")) "(package-loaded (name \"foo\") (ok))")
  (check-equal? (text (package-loaded-message "foo" "load-failed" "foo.rkt:3: unbound identifier"))
                "(package-loaded (name \"foo\") (error \"load-failed\" \"foo.rkt:3: unbound identifier\"))")
  (check-equal? (text (ready-message)) "(ready)")
  (check-equal? (text (done-ok-message 7)) "(done (id 7) (ok))")
  (check-equal? (text (done-error-message 7 "elisp-error" "boom"))
                "(done (id 7) (error \"elisp-error\" \"boom\"))")
  ; See spec/lisp/runtime#R69.
  (let ([huge (done-error-message 7 "lisp-error" (make-string 17000000 #\a))])
    (define message (list-ref (list-ref huge 2) 2))
    (check-equal? (string-length message) (+ 65536 3))
    (check-true (regexp-match? #rx"[.][.][.]$" message))
    (check-true (< (string-length (text huge)) 16777216)))
  (check-equal?
   (text (ops-message 32 7 1
                      (list (op-delete 8 12)
                            (op-insert 8 "WORD")
                            (op-set-point 12)
                            (op-set-prop 8 12 "face" "bold")
                            (op-set-prop 8 12 "face" '()))))
   (string-append "(ops (id 32) (invoke 7) (buffer 1) (list (delete 8 12) (insert 8 \"WORD\") "
                  "(set-point 12) (set-prop 8 12 \"face\" \"bold\") (set-prop 8 12 \"face\" ())))"))
  (check-equal? (text (ops-message 33 #f 1 '())) "(ops (id 33) (invoke ()) (buffer 1) (list))")
  ;; Version 21: the package whose code made the request (principals R57).
  (check-equal? (text (ops-message 38 #f 1 '() #:package "pkg/a.rkt"))
                "(ops (id 38) (invoke ()) (buffer 1) (package \"pkg/a.rkt\") (list))")
  (check-equal? (text (query-message 39 1 '(point) #:invoke 4 #:package "pkg/a.rkt"))
                "(query (id 39) (buffer 1) (get point) (invoke 4) (package \"pkg/a.rkt\"))")
  (check-equal? (text (query-message 34 1 '(buffer-substring 0 5)))
                "(query (id 34) (buffer 1) (get buffer-substring 0 5))")
  (check-equal? (text (query-message 35 1 '(point))) "(query (id 35) (buffer 1) (get point))")
  (check-equal? (text (query-message 36 1 '(point-max)))
                "(query (id 36) (buffer 1) (get point-max))")
  (check-equal? (text (query-message 37 1 '(char-after 3)))
                "(query (id 37) (buffer 1) (get char-after 3))")
  (check-equal?
   (text (define-command-message 1 "upcase-word" 'reversible
           "Convert the word at point to upper case." "lisp/init/commands.rkt" 12))
   (string-append "(define-command (id 1) (name \"upcase-word\") (effect reversible) "
                  "(doc \"Convert the word at point to upper case.\") "
                  "(source \"lisp/init/commands.rkt\" 12))"))
  (check-equal?
   (text (define-package-message 9 "string-inflection" 'elisp "1.0" "names" '("dash" "s")
                                 "third_party/string-inflection.el"))
   (string-append "(define-package (id 9) (name \"string-inflection\") (kind elisp) "
                  "(version \"1.0\") (description \"names\") (depends \"dash\" \"s\") "
                  "(source \"third_party/string-inflection.el\"))"))
  (check-equal? (text (define-package-message 10 "toy" 'lisp "0" "" '() "pkg/toy.rkt"))
                (string-append "(define-package (id 10) (name \"toy\") (kind lisp) (version \"0\") "
                               "(description \"\") (depends) (source \"pkg/toy.rkt\"))"))
  (check-exn exn:fail:contract?
             (lambda () (define-package-message 1 "toy" 'wasm "0" "" '() "pkg/toy.rkt")))
  ;; Version 10 (decision 0055); the same text as protocol/src/message.rs's test.
  (check-equal? (text (define-setting-message 7 "toy-width" '(list-of int) '(1 2) "How wide." #f
                                              "toy.rkt" 4 "toy.rkt"))
                (string-append "(define-setting (id 7) (name \"toy-width\") (type (list-of int)) "
                               "(default (1 2)) (doc \"How wide.\") (local #f) (source \"toy.rkt\" 4) "
                               "(package \"toy.rkt\"))"))
  (check-equal? (text (query-message 9 1 '(setting "helia-author")))
                "(query (id 9) (buffer 1) (get setting \"helia-author\"))")
  (check-equal? (decode-core-message '(setting (name "s/s-x") (value #t))) (setting "s/s-x" #t))
  (check-equal? (text (bind-key-message 2 "global" "C-c u" "upcase-word"))
                "(bind-key (id 2) (layer \"global\") (key \"C-c u\") (command \"upcase-word\"))")
  ;; spec: input/keymaps#R90
  ;; The package whose code binds is named, for the core to hold it to its own keymaps.
  (check-equal? (text (bind-key-message 2 "toy-mode-map" "C-c u" "toy" #f "toy.rkt"))
                "(bind-key (id 2) (layer \"toy-mode-map\") (key \"C-c u\") (command \"toy\") (package \"toy.rkt\"))")
  (check-equal? (text (unbind-key-message 3 "global" "C-c u" "toy.rkt"))
                "(unbind-key (id 3) (layer \"global\") (key \"C-c u\") (package \"toy.rkt\"))")
  (check-equal? (text (label-key-message 4 "global" "C-c" "Mine" "toy.rkt"))
                "(label-key (id 4) (layer \"global\") (key \"C-c\") (label \"Mine\") (package \"toy.rkt\"))")
  (check-equal? (text (gc-pause-message 850 #f)) "(gc-pause (us 850) (major #f))")
  (check-equal? (text (gc-pause-message 0 'major)) "(gc-pause (us 0) (major #t))")
  ;; Version 3.
  (check-equal?
   (text (run-command-message 50 7 1 "web-click" '(14) #f))
   "(run-command (id 50) (invoke 7) (buffer 1) (command \"web-click\") (args (14)) (prefix-arg ()))")
  (check-equal?
   (text (run-command-message 51 7 #f "next-line" '() -3))
   "(run-command (id 51) (invoke 7) (buffer ()) (command \"next-line\") (args ()) (prefix-arg -3))")
  (check-equal?
   (text (create-buffer-message 52 7 "*outline*" "Guide\n" #t))
   "(create-buffer (id 52) (invoke 7) (name \"*outline*\") (text \"Guide\\n\") (show #t))")
  (check-equal?
   (text (create-buffer-message 53 #f "notes" "" #f))
   "(create-buffer (id 53) (invoke ()) (name \"notes\") (text \"\") (show #f))")
  (check-equal? (text (query-message 54 1 '(buffers))) "(query (id 54) (buffer 1) (get buffers))")
  (check-equal?
   (text (query-message 55 1 '(elements () (role "heading") ("id") 100 ())))
   "(query (id 55) (buffer 1) (get elements () (role \"heading\") (\"id\") 100 ()))")
  (check-equal?
   (text (query-message 56 1 '(elements 9 (tag "a" "button") () 2 31)))
   "(query (id 56) (buffer 1) (get elements 9 (tag \"a\" \"button\") () 2 31))"))

(test-case "message constructors validate their arguments"
  (check-exn exn:fail:contract? (lambda () (op-insert -1 "x")))
  (check-exn exn:fail:contract? (lambda () (op-insert 0 'x)))
  (check-exn exn:fail:contract? (lambda () (op-delete 0 1.0)))
  (check-exn exn:fail:contract? (lambda () (op-set-prop 0 1 'face "bold")))
  (check-exn exn:fail:contract? (lambda () (op-set-prop 0 1 "face" 'bold)))
  (check-exn exn:fail:contract? (lambda () (query-message 1 1 '(nonsense))))
  (check-exn exn:fail:contract? (lambda () (query-message 1 1 '(char-after -1))))
  (check-exn exn:fail:contract? (lambda () (query-message 1 1 '(point 3))))
  (check-exn exn:fail:contract? (lambda () (define-command-message 1 "n" 'magical "" "f" 1)))
  (check-exn exn:fail:contract? (lambda () (define-command-message 1 "n" 'pure "" "f" 0)))
  (check-exn exn:fail:contract? (lambda () (bind-key-message 1 'global "a" "c")))
  (check-exn exn:fail:contract? (lambda () (done-error-message 1 'kind "m")))
  (check-exn exn:fail:contract? (lambda () (gc-pause-message 1.5 #f)))
  (check-exn exn:fail:contract? (lambda () (run-command-message 1 'seven 1 "c" '() #f)))
  (check-exn exn:fail:contract? (lambda () (run-command-message 1 #f 1 "c" '() #f 'pkg)))
  (check-exn exn:fail:contract? (lambda () (label-key-message 1 "global" "C-x" 'label)))
  (check-exn exn:fail:contract? (lambda () (bind-key-message 1 "global" "a" "c" 'label)))
  (check-exn exn:fail:contract? (lambda () (message-message 'text)))
  (check-exn exn:fail:contract? (lambda () (run-command-message 1 7 1 'c '() #f)))
  (check-exn exn:fail:contract? (lambda () (run-command-message 1 7 1 "c" '(sym) #f)))
  (check-exn exn:fail:contract? (lambda () (run-command-message 1 7 1 "c" "args" #f)))
  (check-exn exn:fail:contract? (lambda () (run-command-message 1 7 1 "c" '() 1.5)))
  (check-exn exn:fail:contract? (lambda () (create-buffer-message 1 #f 'name "" #f)))
  (check-exn exn:fail:contract? (lambda () (create-buffer-message 1 #f "name" 7 #f)))
  (check-exn exn:fail:contract? (lambda () (query-message 1 1 '(buffers 1))))
  (check-exn exn:fail:contract? (lambda () (query-message 1 1 '(elements () (class "x") () 10 ()))))
  (check-exn exn:fail:contract? (lambda () (query-message 1 1 '(elements () (role heading) () 10 ()))))
  (check-exn exn:fail:contract? (lambda () (query-message 1 1 '(elements () (role "heading") "id" 10 ()))))
  (check-exn exn:fail:contract? (lambda () (query-message 1 1 '(elements () (role "heading") () () ())))))

;; ---------------------------------------------------------------------------------------------
;; Messages: decoding what the core sends. The texts are what the Rust encoder prints for
;; `core_samples` in protocol/src/message.rs, and the examples of docs/reference/protocol.md.

(define (decode text) (decode-core-message (wire-string->datum text)))

(test-case "core -> Lisp messages decode"
  (check-equal? (decode "(welcome (protocol 3))") (welcome 3))
  (check-equal?
   (decode (string-append "(invoke (id 7) (command \"upcase-word\") (args ()) (buffer 1) "
                          "(point 12) (point-max 40) (rev 5) (focus 1) (prefix-arg ()) (deadline-ms 4))"))
   (invoke 7 "upcase-word" '() 1 12 #f 4 40 5 1 #f '()))
  ;; An invoke that serves a `run-command` names the request.
  (check-equal?
   (decode (string-append "(invoke (id 8) (command \"weird \\\"name\\\"\\n\") "
                          "(args (-3 \"λ\" (#t))) (buffer 2) (point 0) (point-max 40) (rev 5) (focus 1) (prefix-arg -4) "
                          "(deadline-ms 0) (request 50))"))
   (invoke 8 "weird \"name\"\n" '(-3 "λ" (#t)) 2 0 -4 0 40 5 1 50 '()))
  (check-equal? (decode "(reply (id 31) (ok \"hello\"))") (reply 31 #t "hello" #f #f))
  (check-equal? (decode "(reply (id 32) (ok ()))") (reply 32 #t '() #f #f))
  (check-equal? (decode "(reply (id 36) (ok 108))") (reply 36 #t 108 #f #f))
  (check-equal?
   (decode "(reply (id 33) (error \"out-of-range\" \"delete 5..9 but point-max is 7\"))")
   (reply 33 #f #f "out-of-range" "delete 5..9 but point-max is 7"))
  (check-equal?
   (decode (string-append "(hook (event \"after-change\") "
                          "(txn (buffer 1) (rev 42) (source \"user\") (kind edit) (changes 1) (tree)))"))
   (hook "after-change" 1 42 "user" 1 'edit '() #f))
  (check-equal?
   (decode (string-append "(hook (event \"after-change\") (txn (buffer ()) (rev 0) (source \"lisp\") "
                          "(kind undo) (changes 0) (tree (removed 9 4) (attr 8 \"class\"))))"))
   (hook "after-change" #f 0 "lisp" 0 'undo '((removed 9 4) (attr 8 "class")) #f))
  ;; Version 11: the handlers a hook is for, and named events with their arguments.
  (check-equal?
   (decode (string-append "(hook (event \"after-change\") (handlers 3 5) "
                          "(txn (buffer 1) (rev 42) (source \"user\") (kind edit) (changes 1) (tree)))"))
   (hook "after-change" 1 42 "user" 1 'edit '() '(3 5)))
  (check-equal?
   (decode "(hook (event \"after-save-hook\") (handlers 2) (args 12 \"/tmp/a b\"))")
   (named-hook "after-save-hook" '(2) '(12 "/tmp/a b"))))

(test-case "field order is irrelevant and unknown fields are ignored"
  (check-equal?
   (decode (string-append "(invoke (future 1 2 3) (deadline-ms 4) (prefix-arg 2) (point 12) (point-max 40) (rev 5) (focus 1) "
                          "(buffer 1) (args (1)) (command \"c\") (id 7))"))
   (invoke 7 "c" (quote (1)) 1 12 2 4 40 5 1 #f (quote ())))
  (check-equal? (decode "(reply (ok #t) (extra) (id 5))") (reply 5 #t #t #f #f)))

(test-case "unknown tags are distinguished from malformed messages"
  (check-pred unknown-message? (decode "(frobnicate (id 1))"))
  (check-equal? (unknown-message-tag (decode "(frobnicate (id 1))")) 'frobnicate)
  (check-pred unknown-message? (decode "(ready)"))
  (for ([bad '("42" "()" "(\"reply\")" "\"reply\"")])
    (check-exn exn:fail:wire:malformed? (lambda () (decode bad)) bad)))

(test-case "malformed known messages keep their id"
  (for ([bad (list "(invoke (id 9) (command upcase) (args ()) (buffer 1) (point 0) (point-max 40) (rev 5) (focus 1) (prefix-arg ()) (deadline-ms 4))"
                   "(invoke (id 9) (command \"c\") (args 3) (buffer 1) (point 0) (point-max 40) (rev 5) (focus 1) (prefix-arg ()) (deadline-ms 4))"
                   "(invoke (id 9) (command \"c\") (args (sym)) (buffer 1) (point 0) (point-max 40) (rev 5) (focus 1) (prefix-arg ()) (deadline-ms 4))"
                   "(invoke (id 9) (command \"c\") (args ()) (buffer 1) (point -1) (point-max 40) (rev 5) (focus 1) (prefix-arg ()) (deadline-ms 4))"
                   "(invoke (id 9) (command \"c\") (args ()) (buffer 1) (point 0) (point-max 40) (rev 5) (focus 1) (prefix-arg \"x\") (deadline-ms 4))"
                   "(invoke (id 9) (command \"c\") (args ()) (point 0) (point-max 40) (rev 5) (focus 1) (prefix-arg ()) (deadline-ms 4))"
                   "(invoke (id 9) (command \"c\") args (buffer 1) (point 0) (point-max 40) (rev 5) (focus 1) (prefix-arg ()) (deadline-ms 4))"
                   "(invoke (id 9) (command \"c\") (args ()) (buffer 1) (point 0) (point-max 40) (rev 5) (focus 1) (prefix-arg ()) (deadline-ms 4) (request \"r\"))"
                   "(reply (id 9))"
                   "(reply (id 9) (ok))"
                   "(reply (id 9) (ok 1 2))"
                   "(reply (id 9) (ok sym))"
                   "(reply (id 9) (error \"kind\"))"
                   "(reply (id 9) (error kind \"message\"))"
                   "(hook (id 9) (event \"e\") (txn (buffer 1) (rev 1) (source \"martian\") (changes 1)))"
                   "(hook (id 9) (event \"e\") (txn (buffer 1) (rev 1) (changes 1)))"
                   "(hook (id 9) (event \"e\"))"
                   "(welcome (id 9) (protocol \"1\"))")])
    (check-exn (lambda (e)
                 (and (exn:fail:wire:malformed? e) (equal? (exn:fail:wire:malformed-id e) 9)))
               (lambda () (decode bad))
               bad))
  (check-exn (lambda (e) (and (exn:fail:wire:malformed? e) (not (exn:fail:wire:malformed-id e))))
             (lambda () (decode "(reply (ok 1))"))))

(test-case "version 6 messages encode as the Rust crate encodes them"
  (define (text datum) (datum->wire-string datum))
  (check-equal? (text (bind-key-message 3 "evil-leader" "SPC b y" "copy-whole-buffer-to-clipboard"
                                        "Copy buffer"))
                "(bind-key (id 3) (layer \"evil-leader\") (key \"SPC b y\") (command \"copy-whole-buffer-to-clipboard\") (label \"Copy buffer\"))")
  (check-equal? (text (label-key-message 4 "evil-leader" "SPC b" "Buffer"))
                "(label-key (id 4) (layer \"evil-leader\") (key \"SPC b\") (label \"Buffer\"))")
  (check-equal? (text (label-key-message 5 "evil-leader" "SPC b" #f))
                "(label-key (id 5) (layer \"evil-leader\") (key \"SPC b\") (label ()))")
  ;; Version 18: a face, its attributes left out where it sets none.
  (check-equal? (text (define-face-message 8 "my-face" "Mine." "keyword" '("#112233" "#445566")
                                           '("error") #f #t))
                "(define-face (id 8) (name \"my-face\") (doc \"Mine.\") (inherit \"keyword\") (foreground \"#112233\" \"#445566\") (background \"error\") (italic #f) (bold #t))")
  (check-equal? (text (define-face-message 9 "plain" "" #f '() '() 'unset 'unset))
                "(define-face (id 9) (name \"plain\") (doc \"\"))")
  ;; With the package that defines it (faces-themes R69).
  (check-equal? (text (define-face-message 10 "p" "" #f '() '() 'unset 'unset "toy.rkt"))
                "(define-face (id 10) (name \"p\") (doc \"\") (package \"toy.rkt\"))")
  (check-equal? (text (message-message "init.rkt:3: oops"))
                "(message (text \"init.rkt:3: oops\"))")
  (check-equal? (text (run-command-message 57 #f #f "set-font" '("JuliaMono" 14) #f
                                           "/home/me/.edom/init.rkt"))
                "(run-command (id 57) (invoke ()) (buffer ()) (command \"set-font\") (args (\"JuliaMono\" 14)) (prefix-arg ()) (package \"/home/me/.edom/init.rkt\"))"))

; spec: lisp/runtime#R10
(test-case "the protocol version is 20"
  (check-equal? protocol-version 29)
  (check-equal? max-frame-length 16777216))

(test-case "process messages (version 4) encode as the Rust crate encodes them and decode"
  (define (text datum) (datum->wire-string datum))
  (check-equal? (text (process-start-message 60 7 "cat" '("-u" "a b") "/tmp" '(("K" . "v"))))
                "(process-start (id 60) (invoke 7) (program \"cat\") (args (\"-u\" \"a b\")) (dir \"/tmp\") (env ((\"K\" \"v\"))))")
  (check-equal? (text (process-start-message 61 #f "lake" '() #f '()))
                "(process-start (id 61) (invoke ()) (program \"lake\") (args ()) (dir ()) (env ()))")
  (check-equal? (text (process-send-message 62 3 "x\ny")) "(process-send (id 62) (process 3) (data \"x\\ny\"))")
  (check-equal? (text (process-close-message 63 3)) "(process-close (id 63) (process 3))")
  (check-equal? (text (process-kill-message 64 3)) "(process-kill (id 64) (process 3))")
  (check-equal? (decode "(process-output (process 3) (stream stderr) (data \"line\\n\"))")
                (process-output 3 'stderr "line\n"))
  (check-equal? (decode "(process-exit (process 3) (code -1))") (process-exit 3 -1))
  (check-equal? (decode "(process-exit (process 4) (code ()))") (process-exit 4 #f))
  (check-exn exn:fail:wire:malformed?
             (lambda () (decode "(process-output (process 3) (stream tty) (data \"\"))"))))

;; Each string is one of protocol/src/message.rs's `version_13_messages_encode_and_decode`.
(test-case "version 13 messages (decisions 0060 to 0062) encode as the Rust crate encodes them"
  (define (text datum) (datum->wire-string datum))
  (check-equal? (text (advise-message 3 "forward-char" 'command 'around 7 "twice" "init.rkt"))
                "(advise (id 3) (name \"forward-char\") (kind command) (how around) (handler 7) (function \"twice\") (package \"init.rkt\"))")
  (check-equal? (text (advise-message 4 "helper" 'function 'before 8))
                "(advise (id 4) (name \"helper\") (kind function) (how before) (handler 8))")
  (check-equal? (text (unadvise-message 5 7)) "(unadvise (id 5) (handler 7))")
  (check-equal? (text (define-derived-mode-message 6 "toy-mode" "text-mode" "Toys." "Toy" #f "toy.rkt" 2 "toy.rkt"))
                "(define-derived-mode (id 6) (name \"toy-mode\") (parent \"text-mode\") (doc \"Toys.\") (mode-name \"Toy\") (layer ()) (source \"toy.rkt\" 2) (package \"toy.rkt\"))")
  (check-equal? (text (define-derived-mode-message 7 "base-mode" #f "" "Base" "base" "toy.rkt" 3))
                "(define-derived-mode (id 7) (name \"base-mode\") (parent ()) (doc \"\") (mode-name \"Base\") (layer \"base\") (source \"toy.rkt\" 3))")
  (check-equal? (text (subscribe-message 8 "after-save-hook" 3 "f" #f 12))
                "(subscribe (id 8) (event \"after-save-hook\") (handler 3) (function \"f\") (buffer 12))")
  (check-equal? (text (run-command-message 9 4 #f "forward-char" '() 2 #:original? #t))
                "(run-command (id 9) (invoke 4) (buffer ()) (command \"forward-char\") (args ()) (prefix-arg 2) (original #t))")
  (check-equal? (text (query-message 10 1 '(major-mode))) "(query (id 10) (buffer 1) (get major-mode))")
  (check-equal? (invoke-advice (decode "(invoke (id 1) (command \"forward-char\") (args ()) (buffer 1) (point 0) (point-max 3) (rev 2) (focus 1) (prefix-arg ()) (deadline-ms 50) (advice 7 8))"))
                '(7 8))
  (check-equal? (decode "(advice-state (inactive 7 9))") (advice-state '(7 9)))
  (check-equal? (decode "(advice-state (inactive))") (advice-state '()))
  (check-exn exn:fail? (lambda () (advise-message 3 "x" (quote command) (quote sideways) 7))))
(test-case "version 14 messages (decisions 0075 to 0078) encode as the Rust crate decodes them"
  (define (text datum) (datum->wire-string datum))
  (check-equal? (text (advise-message 3 "x" 'command 'filter-args 7 #:depth -100))
                "(advise (id 3) (name \"x\") (kind command) (how filter-args) (handler 7) (depth -100))")
  (check-exn exn:fail? (lambda () (advise-message 3 "x" 'command 'around 7 #:depth 101)))
  (check-equal? (text (read-from-minibuffer-message 4 9 "Q: " "" '("a" ("b" "n")) #t
                                                      #:kind 'y-or-n))
                "(read-from-minibuffer (id 4) (invoke 9) (prompt \"Q: \") (initial \"\") (candidates (\"a\" (\"b\" \"n\"))) (require-match #t) (kind y-or-n))")
  (check-exn exn:fail? (lambda () (read-from-minibuffer-message 4 9 "Q: " "" '(1) #f)))
  (check-equal? (text (define-derived-mode-message 5 "a-mode" #f "" "" #f "f" 1 #:body? #t))
                "(define-derived-mode (id 5) (name \"a-mode\") (parent ()) (doc \"\") (mode-name \"\") (layer ()) (source \"f\" 1) (body #t))"))
(test-case "load-package decodes (version 13, decision 0065)"
  (define m (decode-core-message
             '(load-package (name "foo") (dir "/d") (main "foo.rkt")
                            (files ("foo.rkt" "ab") ("lib/x.rkt" "cd"))
                            (grants ("net" "api.example.com")))))
  (check-equal? m (load-package "foo" "/d" "foo.rkt" '(("foo.rkt" "ab") ("lib/x.rkt" "cd"))
                                '((net "api.example.com"))))
  (check-exn exn:fail:wire:malformed?
             (lambda () (decode-core-message '(load-package (name "foo") (dir "/d") (main "m")
                                                            (files ("a")) (grants)))))
  (check-exn exn:fail:wire:malformed?
             (lambda () (decode-core-message '(load-package (name "foo") (dir "/d") (main "m")
                                                            (files) (grants ("code" "x")))))))

(test-case "run-command's positions and a hook's place: optional fields (performance round 2)"
  (define (text datum) (datum->wire-string datum))
  ;; What protocol/src/message.rs decodes and writes back, byte for byte.
  (check-equal? (text (run-command-message 58 7 1 "overlay-make" '(3 0 4) #f #:positions? #t))
                "(run-command (id 58) (invoke 7) (buffer 1) (command \"overlay-make\") (args (3 0 4)) (prefix-arg ()) (positions #t))")
  (define h (decode "(hook (event \"post-command-hook\") (handlers 7) (args) (invoke 43) (buffer 1) (point 12) (point-max 40) (rev 6))"))
  (check-equal? (named-hook-run h) '(43 . 1))
  (check-equal? (named-hook-place h) '(12 40 6))
  ;; From a core that does not send them, or without a run, there is no place.
  (check-false (named-hook-place
                (decode "(hook (event \"post-command-hook\") (handlers 7) (args) (invoke 43) (buffer 1))")))
  (check-false (named-hook-place
                (decode "(hook (event \"post-command-hook\") (handlers 7) (args) (point 12) (point-max 40) (rev 6))")))
  (check-equal? (hook-place
                 (decode "(hook (event \"after-change\") (txn (buffer 1) (rev 5) (source \"user\") (kind edit) (changes 1) (tree)) (handlers 3) (invoke 42) (buffer 1) (point 2) (point-max 9) (rev 5))"))
                '(2 9 5))
  (check-exn exn:fail:wire:malformed?
             (lambda ()
               (decode "(hook (event \"x\") (handlers 7) (args) (invoke 43) (buffer 1) (point -1) (point-max 40) (rev 6))"))))
