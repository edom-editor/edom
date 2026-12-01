; Highlights for Lean 4 (tree-sitter-lean4). Written for edom; 0BSD like the rest of edom.
; Where patterns capture the same node, the last one wins; inner nodes paint over outer ones.

(comment) @comment

[(string) (interpolated_string) (char)] @string
(escape_sequence) @string.escape
(interpolation ["{" "}"] @punctuation.special)

[(number) (float)] @number
[(true) (false)] @constant.builtin

[(hole) (synthetic_hole) (sorry)] @variable.builtin

(attribute) @attribute

(definition name: (identifier) @function)
(axiom name: (identifier) @function)
(constructor name: (identifier) @constructor)
(inductive name: (identifier) @type)
(structure name: (identifier) @type)
(structure_field name: (identifier) @property)
(namespace name: (identifier) @module)
(import module: (identifier) @module)
(open namespace: (identifier) @module)

[
  "abbrev" "axiom" "class" "constant" "def" "deriving" "example" "extends" "inductive"
  "instance" "lemma" "structure" "theorem" "where" "universe" "universes" "variable"
  "namespace" "section" "end" "open" "export" "import" "hiding" "include" "omit"
  "set_option" "notation" "infix" "infixl" "infixr" "prefix" "postfix" "macro"
  "macro_rules" "syntax" "elab" "initialize" "builtin_initialize" "priority"
  "private" "protected" "public" "noncomputable" "partial" "unsafe" "scoped" "local"
  "meta"
] @keyword

[
  "fun" "λ" "let" "have" "show" "suffices" "obtain" "calc" "by" "at" "with"
  "if" "then" "else" "match" "do" "for" "in" "while" "unless" "return" "try" "catch"
  "mut" "next" "case" "rw" "rewrite"
] @keyword

["∀" "forall" "∃" "exists"] @keyword

(binary_expression operator: _ @operator)
["→" "->" "←" "<-" "↔" "×" "¬" "∘" ":=" "=>" "|" "·" "⊢"] @operator

["(" ")" "[" "]" "{" "}" "⟨" "⟩"] @punctuation.bracket
["," ":" "." ";"] @punctuation.delimiter
