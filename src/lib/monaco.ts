/* @refresh reload */
import * as monaco from "monaco-editor";
import { createEffect, createRoot } from "solid-js";
import { effectiveTheme, monoFontStack, settings } from "./settings";
import { registerGdscript } from "./languages/gdscript";
import { registerDotenv } from "./languages/dotenv";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";
import JsonWorker from "monaco-editor/language/json/json.worker.js?worker";
import CssWorker from "monaco-editor/language/css/css.worker.js?worker";
import HtmlWorker from "monaco-editor/language/html/html.worker.js?worker";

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
      default:
        return new EditorWorker();
    }
  },
};

/*
 * Service TypeScript intégré à Monaco désactivé : TypeScript et JavaScript sont servis par le
 * serveur de langage TypeScript 7 (géré par IDEuh, comme les autres langages). Son worker
 * embarque tout le compilateur : en développement, Vite le sert sous forme de 62 Mo de
 * JavaScript, que le processus réseau de WebKitGTK ne supporte pas (il est tué, la page est
 * rechargée et reste blanche). Sans serveur actif, restent la coloration et l'éditeur.
 */
const off = Object.fromEntries(
  [
    "completionItems",
    "hovers",
    "documentSymbols",
    "definitions",
    "references",
    "documentHighlights",
    "rename",
    "diagnostics",
    "documentRangeFormattingEdits",
    "signatureHelp",
    "onTypeFormattingEdits",
    "codeActions",
    "inlayHints",
  ].map((feature) => [feature, false]),
);
for (const defaults of [monaco.typescript.typescriptDefaults, monaco.typescript.javascriptDefaults]) {
  defaults.setModeConfiguration(off);
  defaults.setDiagnosticsOptions({
    noSemanticValidation: true,
    noSyntaxValidation: true,
    noSuggestionDiagnostics: true,
  });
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
    // GDScript (jetons propres, suffixe .gd : les autres langages ne changent pas).
    { token: "entity.name.function.gd", foreground: "56a8f5" },
    { token: "annotation.gd", foreground: "b3ae60" },
    { token: "constant.gd", foreground: "c77dbb" },
    { token: "string.special.gd", foreground: "c77dbb" },
    // Fichiers .env (jetons propres, suffixe .env).
    { token: "key.env", foreground: "56a8f5" },
    { token: "variable.env", foreground: "c77dbb" },
    { token: "constant.env", foreground: "cf8e6d" },
    { token: "string.link.env", foreground: "3d9bd4", fontStyle: "underline" },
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
    { token: "entity.name.function.gd", foreground: "00627a" },
    { token: "annotation.gd", foreground: "9e880d" },
    { token: "constant.gd", foreground: "871094" },
    { token: "string.special.gd", foreground: "871094" },
    { token: "key.env", foreground: "00627a" },
    { token: "variable.env", foreground: "871094" },
    { token: "constant.env", foreground: "0033b3" },
    { token: "string.link.env", foreground: "1750eb", fontStyle: "underline" },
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

registerGdscript();
registerDotenv();

export { monaco };
