// Commandes slash de Claude Code (v2.1.289), d'après https://code.claude.com/docs/en/commands.
// Les commandes de l'utilisateur, du projet et des plugins sont lues à part (claude_cli.rs).
// Toutes ne s'affichent pas pour tout le monde (plateforme, abonnement) : Claude répond
// simplement « commande inconnue » le cas échéant.

export type SlashKind = "commande" | "skill" | "workflow";

export interface SlashCommand {
  name: string;
  /** `<arg>` obligatoire, `[arg]` facultatif. */
  args?: string;
  description: string;
  kind: SlashKind;
  category: string;
}

type Row = [name: string, args: string, description: string, kind?: SlashKind];

const GROUPS: Array<[category: string, rows: Row[]]> = [
  [
    "Conversation",
    [
      ["clear", "[nom]", "Nouvelle conversation, contexte vidé (la mémoire du projet reste)"],
      ["compact", "[instructions]", "Résume la conversation pour libérer du contexte"],
      ["resume", "[session]", "Reprendre une conversation par identifiant ou nom, ou choisir dans la liste"],
      ["rename", "[nom]", "Renommer la session (nom affiché sur la barre de saisie)"],
      ["branch", "[nom]", "Bifurquer la conversation ici pour essayer une autre direction"],
      ["fork", "[prompt]", "Copier la conversation dans une nouvelle session en arrière-plan"],
      ["rewind", "", "Revenir en arrière (conversation et/ou code) ou résumer depuis un message"],
      ["btw", "[question]", "Question annexe, sans l'ajouter à la conversation"],
      ["recap", "", "Résumé de la session en une ligne"],
      ["goal", "[condition|clear]", "Fixer un objectif : Claude continue jusqu'à ce qu'il soit atteint"],
      ["export", "[fichier]", "Exporter la conversation en texte brut"],
      ["copy", "[N]", "Copier la dernière réponse dans le presse-papiers"],
      ["focus", "", "Vue focalisée : dernier prompt, résumé des outils et réponse finale"],
      ["color", "[couleur|default]", "Couleur de la barre de saisie de la session"],
      ["add-dir", "<chemin>", "Donner accès à un dossier supplémentaire pendant la session"],
      ["cd", "<chemin>", "Déplacer la session dans un autre dossier de travail"],
      ["background", "[prompt]", "Détacher la session en agent d'arrière-plan"],
      ["stop", "", "Arrêter la session d'arrière-plan à laquelle on est attaché"],
      ["exit", "", "Quitter Claude Code"],
    ],
  ],
  [
    "Modèle et contexte",
    [
      ["model", "[modèle]", "Changer de modèle (et le garder par défaut)"],
      ["effort", "[niveau|auto|status]", "Niveau de réflexion : low à xhigh, max ou auto"],
      ["fast", "[on|off]", "Activer ou couper le mode rapide"],
      ["advisor", "[modèle|off]", "Conseiller : un second modèle consulté aux moments clés"],
      ["plan", "[description]", "Passer en mode plan"],
      ["context", "[all]", "Visualiser l'occupation du contexte"],
      ["autocompact", "[auto|<tokens>]", "Seuil de compaction automatique du contexte"],
      ["output-style", "[style]", "Lister ou changer le style de réponse"],
      ["memory", "", "Éditer les CLAUDE.md, gérer la mémoire automatique"],
      ["init", "", "Créer un CLAUDE.md pour le projet"],
    ],
  ],
  [
    "Code et revue",
    [
      ["diff", "", "Voir les changements de la copie de travail, dont ceux de Claude"],
      ["code-review", "[niveau] [--fix] [--comment] [PR|branche|chemin]", "Revue du diff ou d'une PR (bugs), --fix pour corriger", "skill"],
      ["review", "[niveau] [--fix] [--comment] [PR|branche|chemin]", "Alias de /code-review", "skill"],
      ["security-review", "", "Chercher des failles de sécurité dans les changements de la branche"],
      ["ultrareview", "[PR ou branche]", "Revue approfondie multi-agents dans le cloud"],
      ["simplify", "[cible]", "Nettoyer et simplifier le code modifié", "skill"],
      ["verify", "", "Vérifier un changement en lançant vraiment l'application", "skill"],
      ["run", "", "Lancer et piloter l'application du projet", "skill"],
      ["run-skill-generator", "", "Apprendre à /run et /verify comment lancer le projet", "skill"],
      ["batch", "<instruction>", "Grand changement découpé et mené en parallèle (worktrees)", "skill"],
      ["autofix-pr", "[prompt]", "Session cloud qui corrige la PR de la branche (CI, commentaires)"],
      ["debug", "[description]", "Journal de débogage de la session et diagnostic", "skill"],
      ["doctor", "", "Bilan de l'installation, avec corrections", "skill"],
    ],
  ],
  [
    "Agents et tâches",
    [
      ["tasks", "", "Travaux d'arrière-plan de la session (sous-agents…)"],
      ["subtask", "<tâche>", "Sous-agent qui hérite de la conversation et travaille en parallèle"],
      ["agents", "", "Rappel pour créer ou gérer les sous-agents"],
      ["list-agents", "", "Agents et sessions à qui Claude peut écrire"],
      ["loop", "[intervalle] [prompt]", "Relancer un prompt à intervalle régulier", "skill"],
      ["schedule", "[description]", "Routines planifiées exécutées dans le cloud"],
      ["deep-research", "<question>", "Recherche web approfondie, rapport sourcé", "workflow"],
      ["workflows", "", "Suivre, mettre en pause ou reprendre les workflows"],
      ["teleport", "", "Rapatrier une session cloud dans ce terminal"],
      ["remote-control", "", "Piloter cette session depuis claude.ai"],
      ["remote-env", "", "Environnement cloud par défaut"],
      ["web-setup", "", "Connecter GitHub pour les sessions cloud (via gh)"],
    ],
  ],
  [
    "Configuration",
    [
      ["config", "[clé=valeur …]", "Réglages : thème, modèle, style de réponse…"],
      ["permissions", "", "Règles allow / ask / deny des outils"],
      ["mcp", "[reconnect|enable|disable …]", "Serveurs MCP : connexions et authentification"],
      ["hooks", "", "Voir la configuration des hooks"],
      ["plugin", "[sous-commande]", "Gérer les plugins"],
      ["reload-plugins", "[--force]", "Recharger les plugins sans redémarrer"],
      ["skills", "", "Lister les skills disponibles"],
      ["reload-skills", "", "Relire les skills et commandes modifiés sur le disque"],
      ["skill-doctor", "", "Coût en contexte et usage de chaque skill"],
      ["update-config", "[demande]", "Décrire un réglage, Claude modifie settings.json", "skill"],
      ["fewer-permission-prompts", "", "Autoriser les commandes en lecture fréquentes", "skill"],
      ["auto-mode-setup", "", "Préparer la configuration du mode auto"],
      ["sandbox", "", "Activer ou couper le bac à sable"],
      ["keybindings", "", "Ouvrir le fichier des raccourcis"],
      ["statusline", "", "Configurer la ligne d'état"],
      ["theme", "", "Thème de couleurs"],
      ["tui", "[default|fullscreen]", "Mode d'affichage du terminal"],
      ["scroll-speed", "", "Vitesse de défilement de la molette"],
      ["terminal-setup", "", "Raccourci Maj+Entrée pour les retours à la ligne"],
      ["voice", "[hold|tap|off]", "Dictée vocale"],
      ["ide", "", "Intégrations IDE et leur état"],
      ["chrome", "", "Réglages de Claude dans Chrome"],
      ["import", "[codex|gemini|cursor]", "Importer la configuration d'un autre outil"],
      ["privacy-settings", "", "Réglages de confidentialité"],
      ["setup-bedrock", "", "Configurer Amazon Bedrock"],
      ["setup-vertex", "", "Configurer Google Cloud (Vertex)"],
    ],
  ],
  [
    "Créations et références",
    [
      ["design", "[brief]", "Maquettes d'interface sur un canevas (Claude Design)", "skill"],
      ["design-sync", "[indice]", "Envoyer le design system React du dépôt à Claude Design", "skill"],
      ["design-login", "", "Autoriser l'accès au design system pour /design-sync"],
      ["slides", "[brief]", "Présentation Claude Slides", "skill"],
      ["dataviz", "[demande]", "Conseils pour graphiques et tableaux de bord", "skill"],
      ["artifacts", "", "Lister et attacher vos artefacts"],
      ["artifact-capabilities", "", "Référence des capacités des artefacts publiés", "skill"],
      ["artifact-diagramming", "", "Conseils pour les diagrammes dans les artefacts", "skill"],
      ["claude-api", "[migrate|upgrade|…]", "Référence de l'API Claude et des agents managés", "skill"],
      ["claude-in-chrome", "[tâche]", "Faire une tâche dans le navigateur (Claude in Chrome)", "skill"],
      ["plugin-authoring", "", "Référence pour écrire un mod"],
      ["workflow-authoring", "", "Référence pour écrire un workflow", "skill"],
    ],
  ],
  [
    "Compte et aide",
    [
      ["help", "", "Aide et commandes disponibles"],
      ["status", "", "Version, modèle, compte et connectivité"],
      ["usage", "", "Coût de la session, limites et statistiques"],
      ["cost", "", "Alias de /usage"],
      ["stats", "", "Alias de /usage"],
      ["insights", "", "Rapport HTML sur vos sessions récentes"],
      ["release-notes", "", "Notes de version"],
      ["feedback", "[message]", "Envoyer un retour sur Claude Code"],
      ["bug", "[message]", "Signaler un bug"],
      ["powerup", "", "Découvrir des fonctions par petites leçons"],
      ["login", "", "Se connecter à son compte Anthropic"],
      ["logout", "", "Se déconnecter"],
      ["upgrade", "", "Passer à une offre supérieure"],
      ["usage-credits", "", "Crédits d'usage quand une limite est atteinte"],
      ["rate-limit-options", "", "Options quand une limite d'usage bloque"],
      ["team-onboarding", "", "Guide d'accueil d'équipe tiré de votre usage"],
      ["install-github-app", "", "Installer l'app GitHub de Claude sur un dépôt"],
      ["install-slack-app", "", "Installer l'app Slack de Claude"],
      ["desktop", "", "Continuer dans l'application de bureau"],
      ["mobile", "", "QR code de l'application mobile"],
      ["passes", "", "Offrir une semaine de Claude Code"],
      ["heapdump", "", "Instantané mémoire pour diagnostic"],
      ["stickers", "", "Commander des autocollants"],
      ["radio", "", "Radio lo-fi Claude FM"],
    ],
  ],
];

export const SLASH_COMMANDS: SlashCommand[] = GROUPS.flatMap(([category, rows]) =>
  rows.map(([name, args, description, kind]) => ({ name, args: args || undefined, description, kind: kind ?? "commande", category })),
);

export const DOC_URL = "https://code.claude.com/docs/en/commands";
