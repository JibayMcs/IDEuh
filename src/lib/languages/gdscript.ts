// GDScript (Godot), absent de Monaco : coloration (Monarch), commentaires, paires et
// indentation après `:`. Les fichiers de scène et de ressource (.tscn, .tres, project.godot)
// sont au format INI.
import * as monaco from "monaco-editor";

const KEYWORDS = [
  "if",
  "elif",
  "else",
  "for",
  "while",
  "match",
  "when",
  "break",
  "continue",
  "pass",
  "return",
  "class",
  "class_name",
  "extends",
  "is",
  "in",
  "as",
  "self",
  "super",
  "signal",
  "func",
  "static",
  "const",
  "enum",
  "var",
  "breakpoint",
  "preload",
  "await",
  "yield",
  "assert",
  "and",
  "or",
  "not",
];
const CONSTANTS = ["true", "false", "null", "PI", "TAU", "INF", "NAN"];
const BUILTIN_TYPES = [
  "void",
  "bool",
  "int",
  "float",
  "String",
  "StringName",
  "NodePath",
  "Array",
  "Dictionary",
  "Callable",
  "Signal",
  "Variant",
  "Object",
  "Color",
  "Rect2",
  "Rect2i",
  "Transform2D",
  "Transform3D",
  "Basis",
  "Quaternion",
  "Plane",
  "AABB",
  "Projection",
  "RID",
  "Vector2",
  "Vector2i",
  "Vector3",
  "Vector3i",
  "Vector4",
  "Vector4i",
  "PackedByteArray",
  "PackedInt32Array",
  "PackedInt64Array",
  "PackedFloat32Array",
  "PackedFloat64Array",
  "PackedStringArray",
  "PackedVector2Array",
  "PackedVector3Array",
  "PackedColorArray",
];

export const gdscriptLanguage: monaco.languages.IMonarchLanguage = {
  defaultToken: "",
  tokenPostfix: ".gd",
  keywords: KEYWORDS,
  constants: CONSTANTS,
  builtinTypes: BUILTIN_TYPES,
  tokenizer: {
    root: [
      [/##.*$/, "comment.doc"],
      [/#.*$/, "comment"],
      [/@[a-zA-Z_]\w*/, "annotation"],
      // Chemins de nœuds : $Joueur/Arme, $"Nom avec espaces", %Unique.
      [/[$%]"[^"]*"/, "string.special"],
      [/[$%][A-Za-z_][\w/]*/, "string.special"],
      [/"""/, "string", "@tripleDouble"],
      [/'''/, "string", "@tripleSingle"],
      // StringName (&"…") et NodePath (^"…").
      [/[&^]?"/, "string", "@double"],
      [/[&^]?'/, "string", "@single"],
      [/0[xX][0-9a-fA-F_]+/, "number.hex"],
      [/0[bB][01_]+/, "number.binary"],
      [/(\d[\d_]*\.?[\d_]*|\.\d[\d_]*)([eE][-+]?\d+)?/, "number"],
      [/(func)(\s+)([A-Za-z_]\w*)/, ["keyword", "", "entity.name.function"]],
      [/(class_name|class|extends)(\s+)([A-Za-z_]\w*)/, ["keyword", "", "type.identifier"]],
      [
        /[A-Za-z_]\w*(?=\s*\()/,
        { cases: { "@keywords": "keyword", "@builtinTypes": "type", "@default": "entity.name.function" } },
      ],
      [
        /[A-Za-z_]\w*/,
        {
          cases: {
            "@keywords": "keyword",
            "@constants": "constant",
            "@builtinTypes": "type",
            "[A-Z][A-Z0-9_]+": "constant",
            "[A-Z]\\w*": "type.identifier",
            "@default": "identifier",
          },
        },
      ],
      [/->|:=|[-+*/%=<>!&|^~]=?/, "operator"],
      [/[{}()[\]]/, "@brackets"],
      [/[,.:;]/, "delimiter"],
    ],
    double: [
      [/[^\\"]+/, "string"],
      [/\\./, "string.escape"],
      [/"/, "string", "@pop"],
    ],
    single: [
      [/[^\\']+/, "string"],
      [/\\./, "string.escape"],
      [/'/, "string", "@pop"],
    ],
    tripleDouble: [
      [/[^"\\]+/, "string"],
      [/\\./, "string.escape"],
      [/"""/, "string", "@pop"],
      [/"/, "string"],
    ],
    tripleSingle: [
      [/[^'\\]+/, "string"],
      [/\\./, "string.escape"],
      [/'''/, "string", "@pop"],
      [/'/, "string"],
    ],
  },
};

export const gdscriptConfiguration: monaco.languages.LanguageConfiguration = {
  comments: { lineComment: "#" },
  brackets: [
    ["{", "}"],
    ["[", "]"],
    ["(", ")"],
  ],
  autoClosingPairs: [
    { open: "{", close: "}" },
    { open: "[", close: "]" },
    { open: "(", close: ")" },
    { open: '"', close: '"', notIn: ["string", "comment"] },
    { open: "'", close: "'", notIn: ["string", "comment"] },
  ],
  surroundingPairs: [
    { open: "{", close: "}" },
    { open: "[", close: "]" },
    { open: "(", close: ")" },
    { open: '"', close: '"' },
    { open: "'", close: "'" },
  ],
  onEnterRules: [
    // Après `func f():`, `if x:`, `class A:`… : un niveau de plus.
    { beforeText: /:\s*(#.*)?$/, action: { indentAction: monaco.languages.IndentAction.Indent } },
  ],
  folding: { offSide: true },
};

let registered = false;

export function registerGdscript() {
  if (registered) return;
  registered = true;
  monaco.languages.register({ id: "gdscript", extensions: [".gd"], aliases: ["GDScript", "gdscript"] });
  monaco.languages.setMonarchTokensProvider("gdscript", gdscriptLanguage);
  monaco.languages.setLanguageConfiguration("gdscript", gdscriptConfiguration);
  // Scènes, ressources et projet Godot : format INI.
  monaco.languages.register({ id: "ini", extensions: [".tscn", ".tres", ".godot", ".import"] });
}
