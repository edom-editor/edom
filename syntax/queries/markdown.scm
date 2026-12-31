; Added to the block query of tree-sitter-markdown. Written for edom; 0BSD like the rest of
; edom. Later patterns win.

; A fenced block is code all through, as an indented one is (edom highlights no language
; inside another).
(code_fence_content) @text.literal
