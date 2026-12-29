/* @refresh reload */
// Traductions de l'interface : un fichier JSON par domaine et par langue
// (locales/<langue>/<domaine>.json, à la racine, partagés
// avec la version native : crates/ideuh-core/src/i18n reprend la même logique). Clé = « domaine.chemin.dans.le.json ».
// `npm run i18n:check` vérifie que le français et l'anglais ont les mêmes clés et que
// toutes les clés utilisées dans le code existent.
import { createEffect, createMemo, createRoot } from "solid-js";
import { setMonacoLanguage } from "./monacoLocale";
import { settings } from "./settings";

export type Lang = "fr" | "en";
type Dict = { [key: string]: string | Dict };

const catalogs: Record<Lang, Record<string, string>> = { fr: {}, en: {} };

function flatten(dict: Dict, prefix: string, out: Record<string, string>) {
  for (const [k, v] of Object.entries(dict)) {
    if (typeof v === "string") out[`${prefix}.${k}`] = v;
    else flatten(v, `${prefix}.${k}`, out);
  }
}

const files = import.meta.glob<{ default: Dict }>("../../locales/*/*.json", { eager: true });
for (const [path, mod] of Object.entries(files)) {
  const m = path.match(/locales\/(fr|en)\/([\w-]+)\.json$/);
  if (m) flatten(mod.default, m[2], catalogs[m[1] as Lang]);
}

const systemLang: Lang = navigator.language.toLowerCase().startsWith("fr") ? "fr" : "en";

/** Langue affichée : réglage `appearance.language`, « auto » = celle du système. */
export const lang = createRoot(() =>
  createMemo<Lang>(() => {
    const l = settings.appearance.language;
    return l === "fr" || l === "en" ? l : systemLang;
  }),
);

/** Locale pour les dates et les nombres (`toLocaleString`). */
export const locale = () => (lang() === "fr" ? "fr-FR" : "en-US");

createRoot(() =>
  createEffect(() => {
    document.documentElement.lang = lang();
    setMonacoLanguage(lang());
  }),
);

/** Pluriel : en français 0 et 1 sont au singulier, en anglais seul 1 l'est. */
function pluralSuffix(count: number): "one" | "other" {
  const n = Math.abs(count);
  return (lang() === "fr" ? n < 2 : n === 1) ? "one" : "other";
}

/**
 * Texte traduit. `{nom}` est remplacé par `params.nom` ; avec `params.count`, les clés
 * `<clé>_one` / `<clé>_other` sont choisies selon le nombre. À appeler dans le rendu
 * (JSX, fonctions) pour suivre le changement de langue, jamais dans une constante de module.
 */
export function t(key: string, params?: Record<string, string | number>): string {
  const cat = catalogs[lang()];
  let k = key;
  if (params && typeof params.count === "number") {
    const plural = `${key}_${pluralSuffix(params.count)}`;
    if (cat[plural] !== undefined || catalogs.fr[plural] !== undefined) k = plural;
  }
  let text = cat[k] ?? catalogs.fr[k] ?? catalogs.en[k];
  if (text === undefined) {
    if (import.meta.env.DEV) console.warn(`[i18n] clé manquante : ${key}`);
    return key;
  }
  if (params) text = text.replace(/\{(\w+)\}/g, (m, p) => (params[p] !== undefined ? String(params[p]) : m));
  return text;
}
