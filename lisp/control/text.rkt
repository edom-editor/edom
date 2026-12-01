#lang racket/base
;; The queries of protocol 17 (searches and lines, decision 0139) answered over a string, for
;; a buffer the Lisp keeps itself: `with-temp-buffer`'s, and a test's. They answer as the
;; core does (core/src/lisp_text.rs), with offsets from 0; a buffer of the core is never
;; copied here, the core answers for it.

(require (only-in "../elisp-lite/regexp.rkt" compile-emacs-regexp regexp-search)
         (only-in "condition.rkt" signal-condition))

(provide text-answer)

(define (flat m)
  (apply append (for/list ([g (in-list m)]) (if g (list (car g) (cdr g)) (list '() '())))))

(define (compile who regexp fold)
  ;; control-library R110: a Lisp buffer's regexp is bounded as a string function's is.
  (when (and (string? regexp) (> (string-utf-8-length regexp) 65536))
    (signal-condition 'invalid-regexp
                      (format "~a: Invalid regexp: longer than 65536 bytes" who)))
  (with-handlers ([(lambda (e) (not (exn:break? e)))
                   (lambda (e) (signal-condition 'invalid-regexp
                                                 (format "~a: Invalid regexp ~s" who regexp)))])
    (compile-emacs-regexp regexp fold)))

;; The answer to GET for TEXT, folding case with FOLD.
(define (text-answer text get fold)
  (define len (string-length text))
  (define (line-start-of p) (let loop ([i p]) (if (and (> i 0) (not (char=? (string-ref text (sub1 i)) #\newline))) (loop (sub1 i)) i)))
  (define (line-end-of p) (let loop ([i p]) (if (and (< i len) (not (char=? (string-ref text i) #\newline))) (loop (add1 i)) i)))
  (case (car get)
    [(search)
     (define-values (regexp from bound backward?) (apply values (cdr get)))
     (define rx (compile 'search regexp fold))
     (cond
       [(not backward?)
        (define end (if (null? bound) len (max from bound)))
        (define m (regexp-search rx (substring text 0 end) from))
        (if m (flat m) '())]
       [else
        (define lower (if (null? bound) 0 (min from bound)))
        (define hay (substring text 0 from))
        (let loop ([at lower] [last #f])
          (define m (and (<= at from) (regexp-search rx hay at)))
          (if m
              (loop (add1 (caar m)) m)
              (if last (flat last) '())))])]
    [(looking-at)
     (define m (regexp-search (compile 'looking-at (cadr get) fold) text (caddr get)))
     (if (and m (= (caar m) (caddr get))) (flat m) '())]
    [(looking-back)
     (define-values (regexp pos limit) (apply values (cdr get)))
     (define rx (compile 'looking-back (string-append "\\(?:" regexp "\\)\\'") fold))
     (define hay (substring text 0 pos))
     ;; Emacs's: the match that ends at point and starts latest, as the core answers.
     (define m (for/or ([i (in-range pos (sub1 (min limit pos)) -1)])
                 (define m (regexp-search rx hay i))
                 (and m (= (caar m) i) m)))
     (if m (flat m) '())]
    [(forward-line)
     (define-values (pos n) (values (cadr get) (caddr get)))
     (cond
       [(<= n 0)
        (let loop ([p (line-start-of pos)] [k 0])
          (cond [(= k (- n)) (list p 0)]
                [(= p 0) (list 0 (- k (- n)))]
                [else (loop (line-start-of (sub1 p)) (add1 k))]))]
       [else
        (let loop ([p pos] [k 0])
          (define e (line-end-of p))
          (cond [(= k n) (list p 0)]
                [(< e len) (loop (add1 e) (add1 k))]
                [else
                 (define shortage (- n k))
                 (list len (if (and (not (= len pos)) (> len 0)
                                    (not (char=? (string-ref text (sub1 len)) #\newline)))
                               (sub1 shortage)
                               shortage))]))])]
    [(line-end) (line-end-of (cadr get))]
    [(line-number)
     (add1 (for/sum ([c (in-string text 0 (cadr get))]) (if (char=? c #\newline) 1 0)))]
    [(count-lines)
     (define a (min (cadr get) (caddr get)))
     (define b (max (cadr get) (caddr get)))
     (+ (for/sum ([c (in-string text a b)]) (if (char=? c #\newline) 1 0))
        (if (and (> b a) (not (char=? (string-ref text (sub1 b)) #\newline))) 1 0))]
    [else (raise-arguments-error 'text-answer "not a query of text" "get" get)]))
