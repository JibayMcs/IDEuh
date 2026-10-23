// Raccourcis globaux personnalisables : chaque commande a ses combinaisons par défaut, que
// `[keys]` de settings.toml (Préférences > Raccourcis) remplace ("" = désactivée ; plusieurs
// combinaisons séparées par des espaces).
// Une combinaison s'écrit « Ctrl+Shift+P » : modificateurs dans l'ordre Ctrl, Alt, Shift,
// puis la touche (lettre en majuscule, chiffre, F1…F12, Enter, ArrowUp…, ou le caractère).
import { createSignal } from "solid-js";
import { settings } from "./settings";

/** Saisie d'un raccourci en cours (Préférences) : les raccourcis globaux se taisent. */
export const [capturingKeys, setCapturingKeys] = createSignal(false);

export type CommandId =
  | "view.files"
  | "view.claude"
  | "view.terminal"
  | "claude.new"
  | "app.preferences"
  | "file.quickOpen"
  | "symbol.search"
  | "symbol.file"
  | "search.files"
  | "palette"
  | "terminal.new"
  | "file.save"
  | "tab.close"
  | "project.open"
  | "orchestrator.open"
  | "web.open"
  | "web.toggle";

export interface KeyCommand {
  id: CommandId;
  defaults: string[];
  /** Actif aussi dans un terminal (où Ctrl+S, Ctrl+W… ont leur propre sens). */
  terminal: boolean;
}

export const KEY_COMMANDS: KeyCommand[] = [
  { id: "view.files", defaults: ["Alt+1"], terminal: true },
  { id: "view.claude", defaults: ["Alt+2"], terminal: true },
  { id: "view.terminal", defaults: ["Alt+3", "Alt+F12"], terminal: true },
  { id: "claude.new", defaults: ["Ctrl+Shift+N"], terminal: true },
  { id: "app.preferences", defaults: ["Ctrl+,"], terminal: true },
  { id: "file.quickOpen", defaults: ["Ctrl+P"], terminal: true },
  { id: "symbol.search", defaults: ["Ctrl+T"], terminal: false },
  // Ctrl+Maj+O (celui de VS Code) est pris par « Orchestrer » : Ctrl+F12, comme JetBrains.
  { id: "symbol.file", defaults: ["Ctrl+F12"], terminal: false },
  { id: "search.files", defaults: ["Ctrl+Shift+F"], terminal: true },
  { id: "palette", defaults: ["Ctrl+Shift+P"], terminal: true },
  { id: "terminal.new", defaults: ["Ctrl+Shift+T"], terminal: true },
  { id: "file.save", defaults: ["Ctrl+S"], terminal: false },
  { id: "tab.close", defaults: ["Ctrl+W"], terminal: false },
  { id: "project.open", defaults: ["Ctrl+O"], terminal: false },
  { id: "orchestrator.open", defaults: ["Ctrl+Shift+O"], terminal: false },
  // Pages web natives : l'ouverture n'a pas de raccourci par défaut (à régler dans Préférences).
  { id: "web.open", defaults: [], terminal: false },
  { id: "web.toggle", defaults: ["Ctrl+Alt+B"], terminal: false },
];

const MODIFIERS = ["Ctrl", "Alt", "Shift", "Meta"] as const;
const ALIASES: Record<string, string> = {
  control: "Ctrl",
  ctrl: "Ctrl",
  alt: "Alt",
  shift: "Shift",
  maj: "Shift",
  meta: "Meta",
  super: "Meta",
  cmd: "Meta",
};

/** Touche d'un événement : chiffres et touches de fonction par position (indépendants de la
 *  disposition, Alt+1 marche en AZERTY), le reste par caractère produit. */
function keyName(e: Pick<KeyboardEvent, "key" | "code">): string | null {
  if (["Control", "Alt", "Shift", "Meta", "AltGraph", "Dead"].includes(e.key)) return null;
  if (/^Digit\d$/.test(e.code)) return e.code.slice(5);
  if (/^F\d{1,2}$/.test(e.code)) return e.code;
  if (e.key === " ") return "Space";
  return e.key.length === 1 ? e.key.toUpperCase() : e.key;
}

/** Combinaison d'un événement clavier (`null` : modificateur seul). */
export function comboOf(e: Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "altKey" | "shiftKey" | "metaKey">) {
  const key = keyName(e);
  if (!key) return null;
  const mods = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Meta"].filter(Boolean);
  return [...mods, key].join("+");
}

/** Forme canonique d'une combinaison saisie (« maj+ctrl+p » → « Ctrl+Shift+P ») ; `null` si invalide. */
export function normalizeCombo(text: string): string | null {
  const parts = text
    .split(/\+(?=.)/)
    .map((p) => p.trim())
    .filter(Boolean);
  if (!parts.length) return null;
  const key = parts.pop()!;
  const mods = new Set<string>();
  for (const p of parts) {
    const m = ALIASES[p.toLowerCase()];
    if (!m) return null;
    mods.add(m);
  }
  const k = key.length === 1 ? key.toUpperCase() : key[0].toUpperCase() + key.slice(1);
  return [...MODIFIERS.filter((m) => mods.has(m)), k].join("+");
}

/** Combinaisons de chaque commande, réglages compris. */
export function keymap(overrides: Record<string, string> = settings.keys ?? {}): Record<CommandId, string[]> {
  const out = {} as Record<CommandId, string[]>;
  for (const c of KEY_COMMANDS) {
    const o = overrides[c.id];
    out[c.id] =
      o === undefined
        ? c.defaults
        : o
            .split(/\s+/)
            .map((x) => normalizeCombo(x))
            .filter((x): x is string => !!x);
  }
  return out;
}

/** Commande déclenchée par une combinaison. */
export function commandFor(combo: string, map = keymap()): CommandId | null {
  for (const c of KEY_COMMANDS) if (map[c.id].includes(combo)) return c.id;
  return null;
}

/** Première combinaison d'une commande, pour l'affichage (vide si désactivée). */
export const keyOf = (id: CommandId) => keymap()[id][0] ?? "";

/** Commandes qui partagent une combinaison (conflits à signaler). */
export function conflicts(map = keymap()): Map<string, CommandId[]> {
  const by = new Map<string, CommandId[]>();
  for (const c of KEY_COMMANDS) for (const k of map[c.id]) by.set(k, [...(by.get(k) ?? []), c.id]);
  return new Map([...by].filter(([, ids]) => ids.length > 1));
}
