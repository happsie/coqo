; JavaScript and JSX definitions (tags conventions: @definition.<kind> and
; @name).

(function_declaration name: (identifier) @name) @definition.function
(generator_function_declaration name: (identifier) @name) @definition.function
(class_declaration name: (identifier) @name) @definition.class

((method_definition name: (_) @name) @definition.constructor
  (#eq? @name "constructor"))
((method_definition name: (_) @name) @definition.method
  (#not-eq? @name "constructor"))
; A field holding a function (`onClick = () => …`) is a method.
(field_definition property: (_) @name
  value: [(arrow_function) (function_expression)]) @definition.method
(field_definition property: (_) @name) @definition.field

; A property holding a function in an object literal (`perform: () => …`)
; is a method, like a shorthand method (`fix(fixer) {…}`).
(pair
  key: [(property_identifier) (string)] @name
  value: [(arrow_function) (function_expression)]) @definition.method

; A component wrapped in `memo(…)` or `forwardRef(…)` (or `React.memo`).
(variable_declarator
  name: (identifier) @name
  value: (call_expression
    function: [(identifier) @_wrap
               (member_expression property: (property_identifier) @_wrap)]
    arguments: (arguments . [(arrow_function) (function_expression)]))
  (#match? @_wrap "^(memo|forwardRef)$")) @definition.function

; `const f = () => …` and `const f = function () {…}` anywhere.
(variable_declarator
  name: (identifier) @name
  value: [(arrow_function) (function_expression) (generator_function)]) @definition.function

; Other top-level variables (functions win the tie above).
(program (lexical_declaration (variable_declarator name: (identifier) @name) @definition.variable))
(program (variable_declaration (variable_declarator name: (identifier) @name) @definition.variable))
(program (export_statement (lexical_declaration (variable_declarator name: (identifier) @name) @definition.variable)))
(program (export_statement (variable_declaration (variable_declarator name: (identifier) @name) @definition.variable)))
