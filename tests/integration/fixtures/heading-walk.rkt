#lang control
;; The heading motions as they were under protocol version 2, kept to measure against
;; (tests/integration/tests/protocol3.rs): they find the headings by walking the page with
;; node queries, one round trip per node visited, and ask a live page to show the heading
;; by setting the attribute "edom-do". lisp/init/page-commands.rkt has what replaced them.


(define heading-tags '("h1" "h2" "h3" "h4" "h5" "h6"))

;; Elements that hold no headings: their subtrees are not walked. A walk costs a query per
;; node visited, so leaving out paragraphs and lists is most of a page.
(define no-headings-below
  '("p" "a" "button" "pre" "ul" "ol" "dl" "table" "select" "label" "img" "input" "textarea"))

;; The headings at or below `node`, in document order.
(define (headings-below node)
  (let ([tag (node-tag node)])
    (cond
      [(not tag) '()]
      [(member tag heading-tags) (list node)]
      [(member tag no-headings-below) '()]
      [else (apply append (map headings-below (node-children node)))])))

;; Where a node's text starts in the buffer's text, or #f for a node with no text.
(define (node-start node)
  (let ([children (node-children node)])
    (cond
      [(equal? (node-kind node) "text") (buffer-offset-of node 0)]
      [(null? children) #f]
      [else (first-start children)])))

;; The first of `nodes` that has text, as where its text starts, or #f.
(define (first-start nodes)
  (cond
    [(null? nodes) #f]
    [else (or (node-start (first nodes))
              (first-start (rest nodes)))]))

;; The first heading of `headings` that starts after position `after`, or #f.
(define (first-heading-after headings after)
  (cond
    [(null? headings) #f]
    [else
     (let ([start (node-start (first headings))])
       (if (and start (> start after))
           (first headings)
           (first-heading-after (rest headings) after)))]))

;; The last heading of `headings` that starts before position `before`, or #f.
(define (last-heading-before headings before)
  (let loop ([left headings] [found #f])
    (cond
      [(null? left) found]
      [else
       (let ([start (node-start (first left))])
         (if (and start (< start before))
             (loop (rest left) (first left))
             found))])))

;; Put the cursor on `heading` and have a live page show it.
(define (go-to-heading heading)
  (let ([start (node-start heading)])
    (when start (goto-char start))
    (when (equal? (node-authority heading) "mirrored")
      (node-set-attribute! heading "edom-do" "focus"))))

(define-command walk-next-heading
  #:effect external
  "Move to the next heading of the page after the cursor. On a live web page the page scrolls to it."
  (let* ([headings (headings-below (buffer-document))]
         [next (first-heading-after headings (point))])
    (if next
        (go-to-heading next)
        (error "No heading after this place"))))

(define-command walk-previous-heading
  #:effect external
  "Move to the last heading of the page before the cursor. On a live web page the page scrolls to it."
  (let* ([headings (headings-below (buffer-document))]
         [previous (last-heading-before headings (point))])
    (if previous
        (go-to-heading previous)
        (error "No heading before this place"))))

(keymap-set eww-mode-map "C-c w n" walk-next-heading)
(keymap-set eww-mode-map "C-c w p" walk-previous-heading)
