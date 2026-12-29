; Coloration de GDScript, écrite pour IDEuh (grammaire : tree-sitter-gdscript).

[(comment) (region_start) (region_end)] @comment

[(string) (string_name) (node_path)] @string
(escape_sequence) @string.escape
(get_node) @string.special

[(integer) (float)] @number
[(true) (false)] @boolean
(null) @constant

(annotation) @attribute

(function_definition name: (name) @function)
(class_definition name: (name) @type)
(class_name_statement (name) @type)
(enum_definition name: (name) @type)
(extends_statement (type) @type)
(typed_parameter type: (type) @type)
(function_definition return_type: (type) @type)
(variable_statement type: (type) @type)

(call . (identifier) @function)
(attribute_call . (identifier) @function)

[(pass_statement) (breakpoint_statement) (static_keyword) (remote_keyword)] @keyword

[
  "if" "elif" "else" "for" "while" "match" "when" "break" "continue" "return"
  "class" "class_name" "extends" "func" "signal" "enum" "const" "var"
  "is" "in" "as" "and" "or" "not" "await"
] @keyword
