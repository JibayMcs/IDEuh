# Assistants

Un assistant est un outil d'IA qu'IDEuh sait piloter. Chacun implémente le trait `Assistant`
(`mod.rs`) ; le registre (`registry.rs`) les donne par identifiant. L'ordonnanceur, le Planner et le
relecteur ne connaissent qu'un `AssistantId` : aucun `match` sur un assistant précis chez eux.

| Fichier       | Contenu                                                                      |
| ------------- | ---------------------------------------------------------------------------- |
| `mod.rs`      | le trait, le tour (`HeadlessTurn`), les sessions, les événements             |
| `id.rs`       | `AssistantId` : sérialisation, SQLite, refus des noms inconnus               |
| `registry.rs` | `AssistantRegistry` : `core.assistants`                                      |
| `claude/`     | Claude Code : tours (`mod.rs`), terminal (`launch.rs`), transcripts (`sessions.rs`), hooks (`hooks.rs`) |
| `codex.rs`    | Codex CLI (`codex exec --json`, sessions, options MCP)                       |
| `local.rs`    | modèle local servi par Ollama, piloté par Codex CLI                          |

Propres à un assistant aussi, hors du dossier : `claude_cli.rs` (commandes `claude`, qui porte
encore l'appel ponctuel commun `Oneshot` et le format de ses réponses), `codex_cli.rs`,
`codex_sessions.rs` et `handoff.rs` (plugin de passation de Claude Code). La conversation détaillée
d'un nœud (`scheduler::node_chat`) et les fichiers modifiés par une conversation (`review.rs`)
lisent encore le format de Claude.

## Identifiant et registre

`AssistantId` s'écrit comme une chaîne (« claude », « codex », « local ») en base, dans les réglages
et dans les outils MCP. serde et SQLite le valident auprès du registre, sans contexte : il n'y a donc
qu'un registre par processus, que `Core` partage.

- avec un `Core` : `core.assistants.of(id)` ;
- sans `Core` : `id.assistant()` ;
- depuis un texte : `AssistantId::parse(texte)`, `None` s'il est inconnu.

Renommer un identifiant rend illisibles les tâches, les graphes et les réglages qui le portent.

## Méthodes du trait

Sans implémentation par défaut (assez pour faire tourner les nœuds d'un graphe) :

| Méthode           | Rôle                                                                              |
| ----------------- | --------------------------------------------------------------------------------- |
| `id`, `name`      | identifiant stable, nom affiché                                                   |
| `capabilities`    | reprise de session, hooks, MCP, quotas, effort, dépendance à bubblewrap           |
| `autonomy_args`   | autonomie (auto, edits, bypass) traduite en options d'un tour sans interface      |
| `turn_command`    | programme, options et variables propres à l'assistant pour un tour                |
| `reader`          | lecteur neuf du flux d'un tour : lignes JSON vers `TurnEvent`                     |
| `log_entries`     | étapes lisibles d'une ligne de journal ; vide si la ligne n'est pas à lui         |
| `session_started` | la tâche a déjà une session à reprendre                                           |

`run_oneshot` n'a pas non plus d'implémentation par défaut : l'appel ponctuel (Planner,
relecture, exploration), rendu au format de `claude -p`.

Avec une implémentation par défaut :

| Méthode               | Rôle                                                  | Par défaut                        |
| --------------------- | ----------------------------------------------------- | --------------------------------- |
| `headless_command`    | commande complète, appelée par l'ordonnanceur         | `turn_command`, tubes, `env`      |
| `oneshot`             | appel ponctuel, noté dans l'historique                | `Oneshot::run` (`run_oneshot`)    |
| `recorded_model`      | modèle noté pour un appel ponctuel                    | celui demandé à l'outil           |
| `agent_model`         | modèle d'un agent (`None` : celui de l'outil)         | le modèle demandé                 |
| `oneshot_model`       | modèle d'un appel ponctuel                            | demandé, sinon celui des réglages |
| `ladder`              | échelle d'escalade                                    | `settings::Assistants::ladder`    |
| `models`              | modèles proposés                                      | ceux de l'échelle                 |
| `quota`               | quota de l'abonnement (bloquant)                      | aucun                             |
| `conversation_engine` | assistant qui mène ses conversations                  | lui-même (local : Codex)          |
| `interactive_command` | conversation dans un terminal, neuve ou reprise       | erreur « pas de session »         |
| `task_command`        | session d'une tâche dans un terminal                  | erreur « pas de session »         |
| `follow_session`      | rattache et suit la session d'un outil sans hooks     | rien                              |
| `tool_session`        | identifiant de la session chez l'outil                | celui d'IDEuh                     |
| `claim_session`       | session déjà rattachée                                | rien                              |
| `stored_sessions`     | sessions enregistrées pour un projet                  | aucune                            |
| `sessions_dir`        | dossier de sessions à surveiller                      | aucun                             |
| `session_journal`, `session_title`, `session_messages`, `session_context`, `session_companion` | lecture d'un transcript ou journal | rien |
| `install_hooks`       | options qui installent les hooks d'une session        | aucune option                     |
| `hook`                | entrée du relais `ideuh --hook` : décision, événement | rien                              |
| `mcp_args`            | serveur MCP d'IDEuh branché sur une conversation      | aucune option                     |

`conversations.rs`, `tasks/session.rs`, `hooks.rs` et `mcp.rs` ne testent aucun assistant : ils
appellent ces méthodes. L'échelle est encore choisie dans `settings.rs`.

## Flux d'un tour

L'ordonnanceur écrit chaque ligne au journal, puis la donne au lecteur, qui rend :

- `Activity` : outil appelé ou message, affiché sur le nœud ;
- `Session` : identifiant choisi par l'outil, enregistré pour le tour suivant ;
- `SandboxFailure` : commande arrêtée par bubblewrap, le tour échoue avec une explication ;
- `Done` : réussite, dernier message, consommation. Sans lui, le tour est un échec, expliqué par
  `last_error` et la sortie d'erreur.

Un journal ne dit pas qui l'a écrit : `AssistantRegistry::log_entries` prend le premier assistant qui
reconnaît la ligne. La conversation détaillée d'un nœud (`scheduler::node_chat`) lit elle-même le
format de Claude et se rabat sur ces étapes pour les autres.

## Ajouter un assistant

1. Un module `assistants/<nom>.rs` avec une structure qui implémente `Assistant`, et une constante
   dans `id.rs`.
2. L'ajouter à `SHARED` dans `registry.rs` : l'ordre est celui de l'affichage.
3. `run_oneshot` garde le format de `claude -p` (`result`, `structured_output`, `usage`).
4. Déclarer ses capacités sans en promettre : `quotas` fait appeler `quota` pour la pause
   automatique, `bubblewrap` fait vérifier le bac à sable avant le lancement.
5. Des tests du lecteur avec de vraies lignes du flux, dans le même module.
6. Ajouter l'identifiant aux schémas MCP d'`executor` (`mcp.rs`) et mettre à jour leur instantané
   (`tests/contracts/README.md`), puis aux choix de l'interface (`src/`).
