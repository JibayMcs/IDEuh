// Langue des textes propres à Monaco (menus, recherche, survols…). Monaco lit sa table de
// messages au moment où il crée ses actions et ses widgets : elle doit être en place avant
// le chargement du module `monaco-editor` (ce fichier est importé en premier par main).
// La langue vient du dernier lancement (les réglages arrivent du backend plus tard) ; un
// changement de langue s'applique aux widgets créés ensuite, et à tout l'éditeur au
// prochain lancement.
import "monaco-editor/nls/lang/fr.js";

type NlsGlobal = { _VSCODE_NLS_MESSAGES?: string[]; _VSCODE_NLS_LANGUAGE?: string };
const nls = globalThis as NlsGlobal;
const french = nls._VSCODE_NLS_MESSAGES;
const LANG_KEY = "ideuh.lang";

/** Messages de Monaco dans la langue de l'interface (anglais : ses textes d'origine). */
export function setMonacoLanguage(lang: "fr" | "en") {
  localStorage.setItem(LANG_KEY, lang);
  nls._VSCODE_NLS_MESSAGES = lang === "fr" ? french : undefined;
  nls._VSCODE_NLS_LANGUAGE = lang;
}

const saved = localStorage.getItem(LANG_KEY);
setMonacoLanguage(
  saved === "fr" || saved === "en" ? saved : navigator.language.toLowerCase().startsWith("fr") ? "fr" : "en",
);
