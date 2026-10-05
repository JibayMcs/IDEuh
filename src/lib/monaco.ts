/* @refresh reload */
import * as monaco from "monaco-editor";
import { createEffect, createRoot } from "solid-js";
import { effectiveTheme, monoFontStack, settings } from "./settings";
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

// tsconfig, settings VS Code, etc. sont du JSON avec commentaires : pas d'erreur pour ça.
monaco.json.jsonDefaults.setDiagnosticsOptions({ validate: true, allowComments: true, trailingCommas: "ignore" });

monaco.editor.defineTheme("ideuh-dark", {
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

monaco.editor.defineTheme("ideuh-light", {
  base: "vs",
  inherit: true,
  rules: [
    { token: "comment", foreground: "8c8c8c", fontStyle: "italic" },
    { token: "keyword", foreground: "0033b3" },
    { token: "string", foreground: "067d17" },
    { token: "number", foreground: "1750eb" },
    { token: "type", foreground: "008080" },
  ],
  colors: {
    "editor.background": "#ffffff",
    "editor.lineHighlightBackground": "#f5f8fe",
    "editorLineNumber.foreground": "#aeb3c2",
    "editorLineNumber.activeForeground": "#767a8a",
    "editor.selectionBackground": "#a6d2ff",
    "diffEditor.insertedTextBackground": "#c9eac966",
    "diffEditor.removedTextBackground": "#fad5d566",
    "diffEditor.insertedLineBackground": "#e8f5e866",
    "diffEditor.removedLineBackground": "#fdeeee66",
  },
});

/** Options des éditeurs, dérivées des réglages (relues à chaque changement). */
export function editorOptions(): monaco.editor.IStandaloneEditorConstructionOptions {
  return {
    theme: effectiveTheme() === "light" ? "ideuh-light" : "ideuh-dark",
    automaticLayout: true,
    fontFamily: monoFontStack(),
    fontSize: settings.editor.fontSize,
    lineHeight: settings.editor.lineHeight,
    minimap: { enabled: settings.editor.minimap },
    wordWrap: settings.editor.wordWrap ? "on" : "off",
    scrollBeyondLastLine: false,
    smoothScrolling: true,
    renderWhitespace: "selection",
    bracketPairColorization: { enabled: true },
    stickyScroll: { enabled: true },
  };
}

// Le thème Monaco est global ; la taille de tabulation est une option de modèle.
createRoot(() => {
  createEffect(() => monaco.editor.setTheme(effectiveTheme() === "light" ? "ideuh-light" : "ideuh-dark"));
  createEffect(() => {
    const tabSize = settings.editor.tabSize;
    for (const model of monaco.editor.getModels()) model.updateOptions({ tabSize });
  });
});

export { monaco };
