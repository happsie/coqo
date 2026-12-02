; Python definitions (tags conventions: @definition.<kind> and @name).
; A function directly in a class is a method (from nesting), and its
; `__init__` the constructor. Decorators stay outside the definition.

(class_definition name: (identifier) @name) @definition.class

((function_definition name: (identifier) @name) @definition.constructor
  (#eq? @name "__init__"))
(function_definition name: (identifier) @name) @definition.function

(type_alias_statement left: (type (identifier) @name)) @definition.type_alias

; Module-level names: an UPPER_CASE one is a constant by convention.
((module (expression_statement
  (assignment left: (identifier) @name) @definition.constant))
  (#match? @name "^_*[A-Z][A-Z0-9_]*$"))
(module (expression_statement
  (assignment left: (identifier) @name) @definition.variable))

; Names a class body assigns or annotates (dataclass fields, attributes).
(class_definition body: (block (expression_statement
  (assignment left: (identifier) @name) @definition.field)))
