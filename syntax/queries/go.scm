; Functions in Go, for edom (0BSD). Go's own query (the tree-sitter-go crate's, which edom
; uses first) puts its generic `(identifier) @variable` and `(field_identifier) @property`
; after the patterns for functions, for a highlighter where the first pattern wins. In
; edom's the last pattern wins (SYN-0003), so these come after it and name functions again.

(call_expression
  function: (identifier) @function)

(call_expression
  function: (identifier) @function.builtin
  (#match? @function.builtin "^(append|cap|clear|close|complex|copy|delete|imag|len|make|max|min|new|panic|print|println|real|recover)$"))

(call_expression
  function: (selector_expression
    field: (field_identifier) @function.method))

(function_declaration
  name: (identifier) @function)

(method_declaration
  name: (field_identifier) @function.method)
