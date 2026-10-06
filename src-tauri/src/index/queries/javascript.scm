; Compléments JavaScript / TypeScript, placés après les requêtes des grammaires : une
; constante de premier niveau n'est qu'une variable si elle n'est pas déjà une fonction.
(program (lexical_declaration (variable_declarator name: (identifier) @name) @definition.variable))
(program (export_statement (lexical_declaration (variable_declarator name: (identifier) @name) @definition.variable)))
