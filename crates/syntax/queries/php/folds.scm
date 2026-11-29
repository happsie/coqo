; PHP folds.
;
; PSR-12 puts the brace of a class or function on its own line, so those fold
; as the whole declaration (the fold starts on the `class` or `function`
; line). Control structures keep the brace on the keyword's line, so their bodies
; fold.

[
  (class_declaration)
  (interface_declaration)
  (trait_declaration)
  (enum_declaration)
  (method_declaration)
  (function_definition)
  (switch_block)
  (match_block)
  (array_creation_expression)
  (arguments)
  (formal_parameters)
] @fold

(if_statement body: (compound_statement) @fold)
(else_clause body: (compound_statement) @fold)
(else_if_clause body: (compound_statement) @fold)
(while_statement body: (compound_statement) @fold)
(do_statement body: (compound_statement) @fold)
(for_statement body: (compound_statement) @fold)
(foreach_statement body: (compound_statement) @fold)
(try_statement body: (compound_statement) @fold)
(catch_clause body: (compound_statement) @fold)
(finally_clause body: (compound_statement) @fold)
(anonymous_function body: (compound_statement) @fold)

(comment) @fold.comment

(namespace_use_declaration) @fold.imports
