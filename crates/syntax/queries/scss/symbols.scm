; SCSS rules, at-rules, mixins and functions, and top-level variables.

(rule_set (selectors) @name) @definition.rule
(media_statement . (_) @name) @definition.rule
(supports_statement . (_) @name) @definition.rule
(keyframes_statement (keyframes_name) @name) @definition.rule
(keyframe_block . (_) @name) @definition.rule
(mixin_statement name: (identifier) @name) @definition.function
(function_statement name: (identifier) @name) @definition.function
(stylesheet (declaration . (variable) @name) @definition.variable)
