; Compléments PHP (avant la requête de la grammaire, qui range les méthodes en fonctions).
(method_declaration name: (name) @name) @definition.method
(enum_declaration name: (name) @name) @definition.enum
(trait_declaration name: (name) @name) @definition.interface
(property_declaration (property_element (variable_name (name) @name))) @definition.property
(const_declaration (const_element (name) @name)) @definition.constant
