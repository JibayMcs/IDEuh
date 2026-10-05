// Commandes slash de Claude Code (v2.1.289), d'après https://code.claude.com/docs/en/commands.
// Les commandes de l'utilisateur, du projet et des plugins sont lues à part (claude_cli.rs).
// Toutes ne s'affichent pas pour tout le monde (plateforme, abonnement) : Claude répond
// simplement « commande inconnue » le cas échéant.

import { lang, t } from "./i18n";

/** Mots français des arguments (`[nom]`, `<chemin>`…) et leur équivalent anglais. */
const ARG_WORDS: Record<string, string> = {
  nom: "name",
  fichier: "file",
  couleur: "color",
  chemin: "path",
  modèle: "model",
  niveau: "level",
  tâche: "task",
  cible: "target",
  demande: "request",
  indice: "hint",
  "sous-commande": "subcommand",
  clé: "key",
  valeur: "value",
  intervalle: "interval",
  branche: "branch",
  ou: "or",
};

/** Arguments affichés dans la langue de l'interface (les mots-clés de Claude restent tels quels). */
function localizeArgs(args: string): string {
  if (lang() === "fr") return args;
  return args.replace(/[\p{L}-]+/gu, (w) => ARG_WORDS[w] ?? w);
}

export type SlashKind = "commande" | "skill" | "workflow";

export interface SlashCommand {
  name: string;
  /** `<arg>` obligatoire, `[arg]` facultatif. */
  args?: string;
  description: string;
  kind: SlashKind;
  category: string;
}

// Descriptions et catégories traduites dans src/locales/<langue>/slash.json
// (`slash.commands.<nom>`, `slash.categories.<catégorie>`).
type Row = [name: string, args: string, kind?: SlashKind];

const GROUPS: Array<[category: string, rows: Row[]]> = [
  [
    "conversation",
    [
      ["clear", "[nom]"],
      ["compact", "[instructions]"],
      ["resume", "[session]"],
      ["rename", "[nom]"],
      ["branch", "[nom]"],
      ["fork", "[prompt]"],
      ["rewind", ""],
      ["btw", "[question]"],
      ["recap", ""],
      ["goal", "[condition|clear]"],
      ["export", "[fichier]"],
      ["copy", "[N]"],
      ["focus", ""],
      ["color", "[couleur|default]"],
      ["add-dir", "<chemin>"],
      ["cd", "<chemin>"],
      ["background", "[prompt]"],
      ["stop", ""],
      ["exit", ""],
    ],
  ],
  [
    "model",
    [
      ["model", "[modèle]"],
      ["effort", "[niveau|auto|status]"],
      ["fast", "[on|off]"],
      ["advisor", "[modèle|off]"],
      ["plan", "[description]"],
      ["context", "[all]"],
      ["autocompact", "[auto|<tokens>]"],
      ["output-style", "[style]"],
      ["memory", ""],
      ["init", ""],
    ],
  ],
  [
    "code",
    [
      ["diff", ""],
      ["code-review", "[niveau] [--fix] [--comment] [PR|branche|chemin]", "skill"],
      ["review", "[niveau] [--fix] [--comment] [PR|branche|chemin]", "skill"],
      ["security-review", ""],
      ["ultrareview", "[PR ou branche]"],
      ["simplify", "[cible]", "skill"],
      ["verify", "", "skill"],
      ["run", "", "skill"],
      ["run-skill-generator", "", "skill"],
      ["batch", "<instruction>", "skill"],
      ["autofix-pr", "[prompt]"],
      ["debug", "[description]", "skill"],
      ["doctor", "", "skill"],
    ],
  ],
  [
    "agents",
    [
      ["tasks", ""],
      ["subtask", "<tâche>"],
      ["agents", ""],
      ["list-agents", ""],
      ["loop", "[intervalle] [prompt]", "skill"],
      ["schedule", "[description]"],
      ["deep-research", "<question>", "workflow"],
      ["workflows", ""],
      ["teleport", ""],
      ["remote-control", ""],
      ["remote-env", ""],
      ["web-setup", ""],
    ],
  ],
  [
    "config",
    [
      ["config", "[clé=valeur …]"],
      ["permissions", ""],
      ["mcp", "[reconnect|enable|disable …]"],
      ["hooks", ""],
      ["plugin", "[sous-commande]"],
      ["reload-plugins", "[--force]"],
      ["skills", ""],
      ["reload-skills", ""],
      ["skill-doctor", ""],
      ["update-config", "[demande]", "skill"],
      ["fewer-permission-prompts", "", "skill"],
      ["auto-mode-setup", ""],
      ["sandbox", ""],
      ["keybindings", ""],
      ["statusline", ""],
      ["theme", ""],
      ["tui", "[default|fullscreen]"],
      ["scroll-speed", ""],
      ["terminal-setup", ""],
      ["voice", "[hold|tap|off]"],
      ["ide", ""],
      ["chrome", ""],
      ["import", "[codex|gemini|cursor]"],
      ["privacy-settings", ""],
      ["setup-bedrock", ""],
      ["setup-vertex", ""],
    ],
  ],
  [
    "creations",
    [
      ["design", "[brief]", "skill"],
      ["design-sync", "[indice]", "skill"],
      ["design-login", ""],
      ["slides", "[brief]", "skill"],
      ["dataviz", "[demande]", "skill"],
      ["artifacts", ""],
      ["artifact-capabilities", "", "skill"],
      ["artifact-diagramming", "", "skill"],
      ["claude-api", "[migrate|upgrade|…]", "skill"],
      ["claude-in-chrome", "[tâche]", "skill"],
      ["plugin-authoring", ""],
      ["workflow-authoring", "", "skill"],
    ],
  ],
  [
    "account",
    [
      ["help", ""],
      ["status", ""],
      ["usage", ""],
      ["cost", ""],
      ["stats", ""],
      ["insights", ""],
      ["release-notes", ""],
      ["feedback", "[message]"],
      ["bug", "[message]"],
      ["powerup", ""],
      ["login", ""],
      ["logout", ""],
      ["upgrade", ""],
      ["usage-credits", ""],
      ["rate-limit-options", ""],
      ["team-onboarding", ""],
      ["install-github-app", ""],
      ["install-slack-app", ""],
      ["desktop", ""],
      ["mobile", ""],
      ["passes", ""],
      ["heapdump", ""],
      ["stickers", ""],
      ["radio", ""],
    ],
  ],
];

/** Commandes intégrées, descriptions et catégories dans la langue courante (à appeler au rendu). */
export function slashCommands(): SlashCommand[] {
  return GROUPS.flatMap(([category, rows]) =>
    rows.map(([name, args, kind]) => ({
      name,
      args: args ? localizeArgs(args) : undefined,
      description: t(`slash.commands.${name}`),
      kind: kind ?? "commande",
      category: t(`slash.categories.${category}`),
    })),
  );
}

export const DOC_URL = "https://code.claude.com/docs/en/commands";
