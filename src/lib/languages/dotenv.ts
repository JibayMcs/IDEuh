// Fichiers d'environnement (.env, .env.local, .env.example, *.env…), absents de Monaco :
// coloration (Monarch), commentaires et paires, complétions des clés (fichier courant, fichiers
// .env voisins, clés courantes) et des variables après `${` ou `$`.
import * as monaco from "monaco-editor";
import { api, basename, dirname } from "../api";

/**
 * Extensions de langages connus : `.env.d.ts` ou `.env.json` restent des fichiers de ces langages
 * (coloration de Monaco), pas des fichiers d'environnement.
 */
const CODE_EXTENSIONS = new Set([
  ".ts",
  ".tsx",
  ".js",
  ".jsx",
  ".mjs",
  ".cjs",
  ".json",
  ".jsonc",
  ".yaml",
  ".yml",
  ".toml",
  ".xml",
  ".ini",
  ".md",
  ".txt",
  ".html",
  ".css",
  ".scss",
  ".py",
  ".rb",
  ".php",
  ".rs",
  ".go",
  ".java",
  ".kt",
  ".cs",
  ".sh",
  ".ps1",
  ".sql",
  ".vue",
  ".svelte",
]);

/** Nom de fichier (en minuscules) d'un fichier d'environnement : .env, .env.*, *.env. */
export function isDotenvFile(name: string): boolean {
  const lower = name.toLowerCase();
  if (lower === ".env") return true;
  if (lower.startsWith(".env.")) return !CODE_EXTENSIONS.has(lower.slice(lower.lastIndexOf(".")));
  return lower.endsWith(".env");
}

/** Clés définies (`CLE=valeur`, `export CLE=valeur`) dans un contenu .env, sans doublon. */
export function dotenvKeys(content: string): string[] {
  const keys = new Set<string>();
  for (const line of content.split(/\r?\n/)) {
    const match = /^\s*(?:export\s+)?([A-Za-z_][\w.-]*)\s*=/.exec(line);
    if (match) keys.add(match[1]);
  }
  return [...keys];
}

/** Clés courantes proposées quand elles ne sont pas déjà définies. */
export const DOTENV_COMMON_KEYS = [
  "APP_ENV",
  "APP_KEY",
  "APP_DEBUG",
  "APP_URL",
  "DB_CONNECTION",
  "DB_HOST",
  "DB_PORT",
  "DB_DATABASE",
  "DB_USERNAME",
  "DB_PASSWORD",
  "NODE_ENV",
  "PORT",
  "DATABASE_URL",
];

export const dotenvLanguage: monaco.languages.IMonarchLanguage = {
  defaultToken: "",
  tokenPostfix: ".env",
  ignoreCase: true,
  tokenizer: {
    // Début de ligne : clé suivie de `=`, mot export, ou commentaire.
    root: [
      [/\s+/, ""],
      [/#.*$/, "comment"],
      [/(export)(\s+)(?=[A-Za-z_])/, ["keyword", ""]],
      [/[A-Za-z_][\w.-]*(?=\s*=)/, "key"],
      [/=/, "operator", "@value"],
    ],
    // Valeur, jusqu'à la fin de la ligne (`@pop` sur `\s*$`). Un `#` ne commence un commentaire
    // qu'en début de valeur ou après un espace : `abc#def` reste une valeur.
    value: [
      [/\s*$/, "", "@pop"],
      [/(\s+)(#.*)$/, ["", "comment"], "@pop"],
      [/#.*$/, "comment", "@pop"],
      [/[A-Za-z][\w+.-]*:\/\/[^\s"'$]*/, "string.link"],
      [/\$\{/, "variable", "@interp"],
      [/\$[A-Za-z_]\w*/, "variable"],
      [/"/, "string", "@double"],
      [/'/, "string", "@single"],
      [/(true|false|yes|no|on|off)(?![\w.-])/, "constant"],
      [/-?\d+(\.\d+)?(?![\w.-])/, "number"],
      [/\s+/, ""],
      [/[^\s$"']+/, "string"],
    ],
    double: [
      [/"/, "string", "@pop"],
      [/[A-Za-z][\w+.-]*:\/\/[^\s"]*/, "string.link"],
      [/\$\{/, "variable", "@interp"],
      [/\$[A-Za-z_]\w*/, "variable"],
      [/\\./, "string.escape"],
      [/[^"\\$]+/, "string"],
      [/\$/, "string"],
    ],
    // Pas d'interpolation ni d'échappement entre apostrophes.
    single: [
      [/'/, "string", "@pop"],
      [/[^']+/, "string"],
    ],
    // Contenu de `${…}` : `${VAR:-défaut}` reste en couleur de variable.
    interp: [
      [/\s*$/, "", "@pop"],
      [/\}/, "variable", "@pop"],
      [/[^}\s]+/, "variable"],
      [/\s+/, ""],
    ],
  },
};

export const dotenvConfiguration: monaco.languages.LanguageConfiguration = {
  comments: { lineComment: "#" },
  brackets: [["{", "}"]],
  autoClosingPairs: [
    { open: "{", close: "}" },
    { open: '"', close: '"', notIn: ["string", "comment"] },
    { open: "'", close: "'", notIn: ["string", "comment"] },
  ],
  surroundingPairs: [
    { open: "{", close: "}" },
    { open: '"', close: '"' },
    { open: "'", close: "'" },
  ],
};

/** Clés connues pour une complétion, avec leur origine (affichée en détail) et leur rang. */
interface KnownKey {
  detail: string;
  tier: number;
}

/**
 * Clés du fichier courant (rang 0), des autres fichiers .env du même dossier (rang 1), puis des
 * clés courantes (rang 2). Un fichier illisible n'empêche pas les autres suggestions.
 */
async function knownKeys(model: monaco.editor.ITextModel): Promise<Map<string, KnownKey>> {
  const keys = new Map<string, KnownKey>();
  const own = basename(model.uri.path);
  for (const key of dotenvKeys(model.getValue())) keys.set(key, { detail: "dans ce fichier", tier: 0 });
  try {
    const entries = await api.readDir(dirname(model.uri.path));
    const siblings = entries
      .filter((e) => !e.isDir && e.name !== own && isDotenvFile(e.name))
      .sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of siblings) {
      const file = await api.readFile(entry.path);
      if (file.kind !== "text") continue;
      for (const key of dotenvKeys(file.content)) {
        if (!keys.has(key)) keys.set(key, { detail: `dans ${entry.name}`, tier: 1 });
      }
    }
  } catch {
    // Dossier non lisible : seules les clés du fichier et les clés courantes restent.
  }
  for (const key of DOTENV_COMMON_KEYS) {
    if (!keys.has(key)) keys.set(key, { detail: "clé courante", tier: 2 });
  }
  return keys;
}

let registered = false;

export function registerDotenv() {
  if (registered) return;
  registered = true;
  monaco.languages.register({ id: "dotenv", extensions: [".env"], filenames: [".env"], aliases: ["dotenv"] });
  monaco.languages.setMonarchTokensProvider("dotenv", dotenvLanguage);
  monaco.languages.setLanguageConfiguration("dotenv", dotenvConfiguration);
  monaco.languages.registerCompletionItemProvider("dotenv", {
    triggerCharacters: ["$", "{"],
    async provideCompletionItems(model, position) {
      const before = model.getLineContent(position.lineNumber).slice(0, position.column - 1);
      const after = model.getLineContent(position.lineNumber).slice(position.column - 1);
      const inInterpolation = /\$\{?\w*$/.test(before);
      // Début de ligne (après `export` éventuel) : une clé, suivie de `=` si elle n'est pas déjà là.
      const atKey = !inInterpolation && /^\s*(?:export\s+)?\w*$/.test(before);
      if (!inInterpolation && !atKey) return { suggestions: [] };

      const word = model.getWordUntilPosition(position);
      const range = new monaco.Range(position.lineNumber, word.startColumn, position.lineNumber, word.endColumn);
      const insertEquals = atKey && !/^\s*=/.test(after);
      const keys = await knownKeys(model);
      return {
        suggestions: [...keys].map(([key, { detail, tier }]) => ({
          label: key,
          kind: monaco.languages.CompletionItemKind.Variable,
          detail,
          insertText: insertEquals ? `${key}=` : key,
          range,
          sortText: `${tier}${key}`,
        })),
      };
    },
  });
}
