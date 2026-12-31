; Highlights for LaTeX (latex-lsp/tree-sitter-latex). Written for edom; 0BSD like the rest
; of edom. Where patterns capture the same node, the last one wins; inner nodes paint over
; outer ones.

[(line_comment) (block_comment) (comment_environment)] @comment

; Sectioning: the command and its title.
(part command: _ @keyword text: (curly_group) @markup.heading)
(chapter command: _ @keyword text: (curly_group) @markup.heading)
(section command: _ @keyword text: (curly_group) @markup.heading)
(subsection command: _ @keyword text: (curly_group) @markup.heading)
(subsubsection command: _ @keyword text: (curly_group) @markup.heading)
(paragraph command: _ @keyword text: (curly_group) @markup.heading)
(subparagraph command: _ @keyword text: (curly_group) @markup.heading)
(title_declaration command: _ @keyword text: (curly_group) @markup.heading)

; Environments.
(begin command: _ @keyword name: (curly_group_text (text) @type))
(end command: _ @keyword name: (curly_group_text (text) @type))

; Definitions and includes.
(new_command_definition command: _ @keyword declaration: (_) @function)
(package_include command: _ @keyword paths: (curly_group_path_list) @string)
(class_include command: _ @keyword path: (curly_group_path) @string)

; Labels, references, citations.
(label_definition command: _ @keyword name: (curly_group_label) @label)
(label_reference command: _ @keyword names: (curly_group_label_list) @label)
(citation command: _ @keyword keys: (curly_group_text_list) @label)

; Mathematics.
[(inline_formula) (displayed_equation) (math_environment)] @string.special
(math_delimiter) @operator

; Bold and emphasised text: the command's argument (its name is a command's, below).
(generic_command
  command: (command_name) @function
  arg: (curly_group) @markup.bold
  (#any-of? @function "\\textbf"))
(generic_command
  command: (command_name) @function
  arg: (curly_group) @markup.italic
  (#any-of? @function "\\emph" "\\textit" "\\textsl"))
(generic_command
  command: (command_name) @function
  arg: (curly_group) @markup.raw
  (#eq? @function "\\texttt"))

; Any other command.
(generic_command command: (command_name) @function)
(command_name) @function

["[" "]" "{" "}"] @punctuation.bracket
["," "="] @punctuation.delimiter
