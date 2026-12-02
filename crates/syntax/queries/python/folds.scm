; Python folds. A block has no closing line, so a compound statement folds
; as a whole from its header line; each `elif`, `else`, `except` and
; `finally` folds on its own too.

[
  (class_definition)
  (function_definition)
  (if_statement)
  (elif_clause)
  (else_clause)
  (for_statement)
  (while_statement)
  (try_statement)
  (except_clause)
  (finally_clause)
  (with_statement)
  (match_statement)
  (case_clause)
  (dictionary)
  (list)
  (set)
  (tuple)
  (dictionary_comprehension)
  (list_comprehension)
  (argument_list)
  (parameters)
] @fold

(comment) @fold.comment

; Docstrings.
(module . (expression_statement (string) @fold.comment))
(block . (expression_statement (string) @fold.comment))

[
  (import_statement)
  (import_from_statement)
  (future_import_statement)
] @fold.imports
