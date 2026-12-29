; Coloration de Kotlin, écrite pour IDEuh (grammaire : tree-sitter-kotlin-ng).

[(line_comment) (block_comment) (shebang)] @comment

[(string_literal) (multiline_string_literal) (character_literal)] @string
(escape_sequence) @string.escape

[(number_literal) (float_literal)] @number
; La grammaire lit ces mots comme de simples identifiants.
((identifier) @boolean (#any-of? @boolean "true" "false"))
((identifier) @constant (#eq? @constant "null"))
((identifier) @keyword (#any-of? @keyword "break" "continue"))

(annotation) @attribute
(label) @attribute

(function_declaration name: (identifier) @function)
(call_expression . (identifier) @function)
(class_declaration name: (identifier) @type)
(object_declaration name: (identifier) @type)
(user_type (identifier) @type)

[(this_expression) (super_expression)] @variable.special

[
  "abstract" "as" "as?" "by" "catch" "class" "companion" "const" "constructor" "data" "do"
  "else" "enum" "final" "finally" "for" "fun" "get" "if" "import" "in" "infix" "init" "inline"
  "inner" "interface" "internal" "is" "lateinit" "object" "open" "operator" "out" "override"
  "package" "private" "protected" "public" "return" "sealed" "set" "suspend" "throw" "try"
  "typealias" "val" "var" "vararg" "when" "where" "while"
] @keyword
