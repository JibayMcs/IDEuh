; Définitions GDScript (la grammaire n'en fournit pas).
(class_name_statement name: (name) @name) @definition.class
(class_definition name: (name) @name) @definition.class
(function_definition name: (name) @name) @definition.function
(signal_statement name: (name) @name) @definition.event
(enum_definition name: (name) @name) @definition.enum
(source (const_statement name: (name) @name) @definition.constant)
(class_body (const_statement name: (name) @name) @definition.constant)
(source (variable_statement name: (name) @name) @definition.variable)
(class_body (variable_statement name: (name) @name) @definition.variable)
