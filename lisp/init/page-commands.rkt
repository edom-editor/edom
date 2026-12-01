#lang control
;; Commands for rendered pages, defined in the control Lisp. They edit the tree, not text.
;; Only the heading moves have keys here (`] ]` and `[ [` in evil's normal state); `C-c`
;; with a letter is the user's (lisp/examples/page-keys.rkt binds some, for the tests).

;; The block-level elements of a page that `zap-element` removes.
(define zappable
  '("p" "li" "h1" "h2" "h3" "h4" "h5" "h6" "pre" "blockquote" "div" "section" "article"
    "aside" "header" "footer" "nav" "figure" "table" "ul" "ol" "dl" "form"))

;; The nearest element at or above `node` that is one of `zappable`, or #f.
(define (enclosing-block node)
  (cond
    [(not node) #f]
    [(member (node-tag node) zappable) node]
    [else (enclosing-block (node-parent node))]))

(define-command zap-element
  ;; External: on a live web page the core asks the page to remove the element, which undo
  ;; does not put back there (SEC-0075). On the built-in renderer's pages undo does.
  #:effect external
  "Remove the block of the page that the cursor is in: the paragraph, list item, heading or other block element around it. On a page of the built-in renderer undo puts it back; on a web page it is gone until the page is loaded again."
  ;; One `remove-node` in the command's batch: a transaction in the core's log like any
  ;; other edit. Finding the block costs one query per level walked up.
  (let ([block (enclosing-block (focused-node))])
    (if block
        (node-remove! block)
        (error "There is no block element here"))))

;; ---------------------------------------------------------------------------------------------
;; Headings of a page, read through the tree.
;;
;; A web page the system's web view shows is mirrored into the tree as elements the editor
;; does not own (`node-authority` says "mirrored"). These commands ask the core for the
;; page's headings with one `elements` query: every element with the role "heading" below
;; the buffer's document, in document order, each with where its text starts in the
;; buffer. (Under protocol version 2 they walked the mirror with a query per node visited;
;; tests/integration/tests/protocol3.rs counts both.) On a live web page they then run the
;; core's `web-focus` command for the heading's node, which asks the page to focus the
;; element and scroll it into view. A page rendered by the editor itself has the cursor on
;; it and needs no such step.

;; The headings that have text in the buffer, in document order.
(define (page-headings)
  (filter element-start (elements-by-role "heading")))

;; The first heading of `headings` that starts after position `after`, or #f.
(define (first-heading-after headings after)
  (cond
    [(null? headings) #f]
    [(> (element-start (first headings)) after) (first headings)]
    [else (first-heading-after (rest headings) after)]))

;; The last heading of `headings` that starts before position `before`, or #f.
(define (last-heading-before headings before)
  (let loop ([left headings] [found #f])
    (cond
      [(null? left) found]
      [(< (element-start (first left)) before) (loop (rest left) (first left))]
      [else found])))

;; Put the cursor on `heading` and have a live page show it.
(define (go-to-heading heading)
  (goto-char (element-start heading))
  (when (equal? (node-authority (element-id heading)) "mirrored")
    (run-command 'web-focus (element-id heading))))

(define-command page-next-heading
  #:effect external
  "Move to the next heading of the page after the cursor. On a live web page the page scrolls to it."
  (let ([next (first-heading-after (page-headings) (point))])
    (if next
        (go-to-heading next)
        (error "No heading after this place"))))

(define-command page-previous-heading
  #:effect external
  "Move to the last heading of the page before the cursor. On a live web page the page scrolls to it."
  (let ([previous (last-heading-before (page-headings) (point))])
    (if previous
        (go-to-heading previous)
        (error "No heading before this place"))))

(evil-define-key 'normal eww-mode-map "] ]" page-next-heading)
(evil-define-key 'normal eww-mode-map "[ [" page-previous-heading)

;; ---------------------------------------------------------------------------------------------
;; An outline of the page in a buffer of its own.

;; "h2" is level 2; an element that is a heading by its role alone is level 1.
(define (heading-level heading)
  (let* ([tag (element-tag heading)]
         [n (and (string-prefix? tag "h") (string->number (substring tag 1)))])
    (if (and n (integer? n) (<= 1 n 6)) n 1)))

;; Two spaces for each level below the first.
(define (indent level)
  (if (<= level 1) "" (string-append "  " (indent (sub1 level)))))

;; One line of the outline: the heading's text, indented by its level.
(define (outline-line heading)
  (string-append (indent (heading-level heading))
                 (string-trim (node-text (element-id heading)))
                 "\n"))

(define-command page-outline
  #:effect local
  "Show the headings of the page in a new buffer, one to a line, indented by level."
  (let ([headings (page-headings)])
    (if (null? headings)
        (error "This page has no headings")
        (create-buffer "*outline*"
                       (apply string-append (map outline-line headings))
                       #:show? #t))))
