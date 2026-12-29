// Commandes slash de Claude Code, d'après https://code.claude.com/docs/en/commands. La liste est
// partagée avec la version native : crates/ideuh-core/src/slash_commands.json.
// Les commandes de l'utilisateur, du projet et des plugins sont lues à part (claude_cli.rs).
// Toutes ne s'affichent pas pour tout le monde (plateforme, abonnement) : Claude répond
// simplement « commande inconnue » le cas échéant.

import shared from "../../crates/ideuh-core/src/slash_commands.json";
import { lang, t } from "./i18n";

/** Mots français des arguments (`[nom]`, `<chemin>`…) et leur équivalent anglais. */
const ARG_WORDS: Record<string, string> = shared.argWords;

/** Version de Claude Code décrite par la liste, et sa page de référence. */
export const SLASH_SOURCE = { version: shared.version, url: shared.url };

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

// Descriptions et catégories traduites dans locales/<langue>/slash.json
// (`slash.commands.<nom>`, `slash.categories.<catégorie>`).

/** Commandes intégrées, descriptions et catégories dans la langue courante (à appeler au rendu). */
export function slashCommands(): SlashCommand[] {
  return shared.groups.flatMap(({ category, commands }) =>
    commands.map((command: { name: string; args?: string; kind?: string }) => ({
      name: command.name,
      args: command.args ? localizeArgs(command.args) : undefined,
      description: t(`slash.commands.${command.name}`),
      kind: (command.kind ?? "commande") as SlashKind,
      category: t(`slash.categories.${category}`),
    })),
  );
}
