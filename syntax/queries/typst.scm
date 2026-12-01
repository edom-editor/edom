; Highlights for Typst (uben0/tree-sitter-typst). Written for edom; 0BSD like the rest of edom.
; Where patterns capture the same node, the last one wins; inner nodes paint over outer ones.

(comment) @comment

; Markup.
(heading) @markup.heading
(strong) @markup.bold
(emph) @markup.italic
(raw_span) @markup.raw
(raw_blck) @markup.raw
(raw_blck lang: (ident) @attribute)
(url) @markup.link.url
[(label) (ref)] @label
(item "-" @markup.list)
(term ["/" ":"] @markup.list)
(escape) @string.escape
[(shorthand) (linebreak)] @constant.builtin

; Code.
(call item: (ident) @function)
(call item: (field field: (ident) @function))
(string) @string
(number) @number
[(bool) (none) (auto)] @constant.builtin
"#" @keyword

[
  "let" "set" "show" "import" "include" "as" "context"
  "if" "else" "for" "while" "in" "return" "break" "continue"
] @keyword
["and" "or" "not"] @keyword.operator

["+" "-" "*" "/" "==" "!=" "<" "<=" ">" ">=" "=" "=>" "!" "^" "_" ".."] @operator
(math "$" @punctuation.special)

["(" ")" "[" "]" "{" "}"] @punctuation.bracket
["," ";" ":" "."] @punctuation.delimiter
