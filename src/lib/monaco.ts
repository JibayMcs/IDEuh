/* @refresh reload */
import * as monaco from "monaco-editor";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";
import JsonWorker from "monaco-editor/language/json/json.worker.js?worker";
import CssWorker from "monaco-editor/language/css/css.worker.js?worker";
import HtmlWorker from "monaco-editor/language/html/html.worker.js?worker";
import TsWorker from "monaco-editor/language/typescript/ts.worker.js?worker";

self.MonacoEnvironment = {
  getWorker(_id: string, label: string) {
    switch (label) {
      case "json":
        return new JsonWorker();
      case "css":
      case "scss":
      case "less":
        return new CssWorker();
      case "html":
      case "handlebars":
      case "razor":
        return new HtmlWorker();
      case "typescript":
      case "javascript":
        return new TsWorker();
      default:
        return new EditorWorker();
    }
  },
};

// Sans projet TS chargé (pas de LSP en V0.1), la validation sémantique ne produit que
// des faux positifs (imports introuvables…). On garde la syntaxe seulement.
for (const defaults of [monaco.typescript.typescriptDefaults, monaco.typescript.javascriptDefaults]) {
  defaults.setDiagnosticsOptions({ noSemanticValidation: true, noSyntaxValidation: false });
}

monaco.editor.defineTheme("ideeuh-dark", {
  base: "vs-dark",
  inherit: true,
  rules: [
    { token: "comment", foreground: "7a7e85", fontStyle: "italic" },
    { token: "keyword", foreground: "cf8e6d" },
    { token: "string", foreground: "6aab73" },
    { token: "number", foreground: "2aacb8" },
    { token: "type", foreground: "b3ae60" },
  ],
  colors: {
    "editor.background": "#1e1f22",
    "editor.lineHighlightBackground": "#26282e",
    "editorLineNumber.foreground": "#4b5059",
    "editorLineNumber.activeForeground": "#a1a3ab",
    "editorGutter.background": "#1e1f22",
    "editor.selectionBackground": "#214283",
    "editorIndentGuide.background1": "#2b2d30",
    "minimap.background": "#1e1f22",
    "scrollbarSlider.background": "#4e515766",
    "diffEditor.insertedTextBackground": "#3d7a4033",
    "diffEditor.removedTextBackground": "#a3373733",
    "diffEditor.insertedLineBackground": "#2a3a2c66",
    "diffEditor.removedLineBackground": "#3d272766",
  },
});

export const editorOptions: monaco.editor.IStandaloneEditorConstructionOptions = {
  theme: "ideeuh-dark",
  automaticLayout: true,
  fontFamily: "'JetBrains Mono Variable', 'JetBrains Mono', 'DejaVu Sans Mono', monospace",
  fontSize: 13,
  lineHeight: 20,
  minimap: { enabled: false },
  scrollBeyondLastLine: false,
  smoothScrolling: true,
  renderWhitespace: "selection",
  bracketPairColorization: { enabled: true },
  stickyScroll: { enabled: true },
};

export { monaco };
