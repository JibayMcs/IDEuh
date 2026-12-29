# Assistants

Un assistant est un outil d'IA qu'IDEuh sait piloter. Chacun implémente le trait `Assistant`
(`mod.rs`) ; le registre (`registry.rs`) les donne par identifiant. L'ordonnanceur, le Planner et le
relecteur ne connaissent qu'un `AssistantId` : aucun `match` sur un assistant précis chez eux.

| Fichier       | Contenu                                                                      |
| ------------- | ---------------------------------------------------------------------------- |
| `mod.rs`      | le trait, le tour (`HeadlessTurn`), les sessions, les événements             |
| `id.rs`       | `AssistantId` : sérialisation, SQLite, refus des noms inconnus               |
| `registry.rs` | `AssistantRegistry` : `core.assistants`                                      |
| `chat.rs`     | conversation détaillée d'un nœud (`Chat`), remplie par `read_chat`           |
| `claude/`     | Claude Code : tours (`mod.rs`), terminal (`launch.rs`), transcripts (`sessions.rs`), hooks (`hooks.rs`), conversation d'un nœud (`chat.rs`) |
| `codex.rs`    | Codex CLI (`codex exec --json`, sessions, options MCP)                       |
| `local.rs`    | modèle local servi par Ollama, piloté par Codex CLI                          |
| `declared.rs` | assistants déclarés par les réglages (`[[assistants.custom]]`)               |

Propres à un assistant aussi, hors du dossier : `claude_cli.rs` (commandes `claude`, qui porte
encore l'appel ponctuel commun `Oneshot` et le format de ses réponses), `codex_cli.rs`,
`codex_sessions.rs` et `handoff.rs` (plugin de passation de Claude Code).

Exceptions : ces modules communs appellent encore `assistants::claude` sans passer par le trait.

| Où                                                             | Ce qui est propre à Claude                                     |
| -------------------------------------------------------------- | -------------------------------------------------------------- |
| `mcp.rs`, `mcp_install`                                        | installe le serveur par `claude mcp add` (`resolve_claude`)    |
| `review.rs`                                                    | fichiers modifiés par une conversation, lus de son transcript  |
| `media.rs`                                                     | médias produits par un agent, lus de la sortie de ses outils   |
| `tasks/migrate.rs`, `keep_claude_session`                      | sessions qui suivent un worktree déplacé                       |
| `conversations.rs`, test de la liste                           | transcripts de test au format de Claude (`sessions_from`)      |
| `scheduler/mod.rs`, `stopped_node_model_reaches_the_agent` et `read_only_dirs_reach_the_agent_as_read_only` | tests des options de `claude` (`agent_options`, `permission_path`) |
| `contracts/mod.rs`                                             | contrat des configurations MCP de Claude et de Codex           |

## Identifiant et registre

`AssistantId` s'écrit comme une chaîne (« claude », « codex », « local ») en base, dans les réglages
et dans les outils MCP. serde le valide auprès du registre, sans contexte : il n'y a donc qu'un
registre par processus, que `Core` partage.

Une **demande** (outil MCP, commande de l'interface) refuse un nom inconnu. Une valeur
**enregistrée** (base, réglages, configuration d'un graphe) est toujours relue
(`AssistantId::stored`, `stored_id`) : retirer une déclaration ne rend rien illisible, le
lancement dit simplement que l'assistant n'est plus déclaré.

- avec un `Core` : `core.assistants.of(id)` ;
- sans `Core` : `id.assistant()` ;
- depuis un texte : `AssistantId::parse(texte)`, `None` s'il est inconnu.

Renommer un identifiant laisse les tâches, les graphes et les réglages qui le portent sans assistant.

## Méthodes du trait

Sans implémentation par défaut (assez pour faire tourner les nœuds d'un graphe) :

| Méthode           | Rôle                                                                              |
| ----------------- | --------------------------------------------------------------------------------- |
| `id`, `name`      | identifiant stable, nom affiché                                                   |
| `capabilities`    | reprise de session, hooks, MCP, quotas, effort, bubblewrap, coût, verrous         |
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
| `ladder`, `has_ladder` | échelle d'escalade, et faut-il la montrer vide       | aucune                            |
| `models`              | modèles proposés                                      | ceux de l'échelle                 |
| `quota`               | quota de l'abonnement (bloquant)                      | aucun                             |
| `declared`, `problem` | déclaré par les réglages ; pourquoi on ne peut pas le choisir | intégré, aucun problème |
| `interactive`         | ouvre des sessions dans un terminal                   | oui                               |
| `conversation_engine` | assistant qui mène ses conversations                  | lui-même (local : Codex)          |
| `interactive_command` | conversation dans un terminal, neuve ou reprise       | erreur « pas de session »         |
| `task_command`        | session d'une tâche dans un terminal                  | erreur « pas de session »         |
| `follow_session`      | rattache et suit la session d'un outil sans hooks     | rien                              |
| `tool_session`        | identifiant de la session chez l'outil                | celui d'IDEuh                     |
| `claim_session`       | session déjà rattachée                                | rien                              |
| `stored_sessions`     | sessions enregistrées pour un projet                  | aucune                            |
| `sessions_dir`        | dossier de sessions à surveiller                      | aucun                             |
| `session_journal`, `session_title`, `session_messages`, `session_context`, `session_companion` | lecture d'un transcript ou journal | rien |
| `delete_session`      | met à la corbeille les fichiers d'une session, et eux seuls | refus                       |
| `read_chat`           | range une ligne de journal dans la conversation détaillée | étapes de `log_entries`       |
| `install_hooks`       | options qui installent les hooks d'une session        | aucune option                     |
| `hook`                | entrée du relais `ideuh --hook` : décision, événement | rien                              |
| `mcp_args`            | serveur MCP d'IDEuh branché sur une conversation      | aucune option                     |

`conversations.rs`, `tasks/session.rs`, `hooks.rs` et `mcp.rs` ne distinguent aucun assistant, hors
des exceptions listées plus haut : ils appellent ces méthodes. L'interface lit la liste par
`assistants::list` (commande `assistants_list`) et les quotas par `assistants::usage`
(`assistant_usage`).

`delete_session` ne supprime rien lui-même : il donne chaque chemin à la fonction `trash` reçue
(la corbeille du système), après avoir vérifié l'identifiant. `conversations::delete` a déjà refusé
une session ouverte.

## Flux d'un tour

L'ordonnanceur écrit chaque ligne au journal, puis la donne au lecteur, qui rend :

- `Activity` : outil appelé ou message, affiché sur le nœud ;
- `Session` : identifiant choisi par l'outil, enregistré pour le tour suivant ;
- `SandboxFailure` : commande arrêtée par bubblewrap, le tour échoue avec une explication ;
- `Done` : réussite, dernier message, consommation. Sans lui, le tour est un échec, expliqué par
  `last_error` et la sortie d'erreur.

La sortie est donnée ligne à ligne au lecteur (`feed_line`), puis `finish` reçoit le code de
sortie : c'est lui qui termine un tour en texte brut, dont les lignes sont marquées au journal
(`journal`).

Un journal ne dit pas qui l'a écrit : `AssistantRegistry::log_entries` prend le premier assistant qui
reconnaît la ligne, et `AssistantRegistry::read_chat` fait de même pour la conversation détaillée
d'un nœud (`scheduler::graph_node_chat`). Claude y range chaque appel d'outil avec son résultat ; les
autres, leurs étapes résumées.

## Verrous des autres tâches

L'ordonnanceur ne lance jamais ensemble deux nœuds dont les verrous exclusifs se recouvrent. Pendant
un tour, il donne aussi à l'assistant les zones verrouillées par les autres tâches
(`HeadlessTurn::denied`). Seul un assistant qui a la capacité `write_locks` les fait respecter :

| Assistant     | Verrous appliqués                                                              |
| ------------- | ------------------------------------------------------------------------------ |
| Claude        | en partie : le hook d'IDEuh refuse Edit, Write, MultiEdit et NotebookEdit      |
| Codex, local  | non : ils n'ont pas de hook, et leur bac à sable ouvre tout le worktree        |
| déclarés      | non : `IDEUH_DENY_PATHS` leur est passé, IDEuh ne vérifie pas qu'ils le lisent |

- Avec Claude, une commande Bash (`sed -i`, redirection, `tee`…) écrit dans un fichier verrouillé
  sans passer par le hook ; le bac à sable de l'autonomie « auto » ne l'arrête pas, le fichier étant
  dans le worktree de la tâche.
- Chaque tâche écrit dans son propre worktree : une écriture hors verrou n'abîme pas le travail d'une
  autre tâche, elle peut provoquer un conflit à l'intégration.
- Quand l'agent d'un assistant sans cette capacité démarre alors que d'autres tâches tiennent des
  verrous, l'ordonnanceur note un avertissement au journal du graphe (`graph_events`, `warning`) et
  l'affiche dans l'activité du nœud, une fois par nœud et par exécution.

## Réseau du bac à sable de Codex

En autonomie « edits », un tour sans interface a le réseau et une session dans un terminal ne l'a
pas. C'est voulu : dans un terminal, Codex demande avant de sortir du bac à sable ; sans interface,
personne ne répondrait, et une installation de paquets échouerait.

## Assistants déclarés

Une table `[[assistants.custom]]` des réglages décrit un assistant de plus : identifiant, nom,
binaire, gabarits des commandes (tour, reprise, appel ponctuel, sessions interactives), format du
flux (`claude`, `codex` ou `text`), arguments d'autonomie, environnement, modèles, échelle et
capacités (`resume`, `mcp`, `effort`). Les variables et deux exemples commentés sont dans le
fichier des réglages (`settings::render`). Le registre les recharge avec les réglages ; les
schémas MCP listent alors leurs identifiants (sans déclaration, ils sont ceux des contrats).

- Une déclaration refusée (`Declaration::validate`, identifiant intégré ou en double) est signalée
  au journal et dans la liste des assistants (`AssistantInfo::problem`, affiché dans les
  préférences), gardée dans le fichier, et ne peut ni être choisie ni être lancée. De deux
  déclarations du même identifiant, la première le garde.
- IDEuh n'impose à ces commandes ni bac à sable, ni verrous de fichiers, ni lecture seule : ce
  sont leurs options (`auto_args`, `oneshot_command`…) qui les limitent. `IDEUH_DENY_PATHS` leur
  est passé, à elles de le respecter.
- La lecture seule des appels ponctuels (relecture, planification, `Tools::ReadOnly`) repose
  entièrement sur `oneshot_command` : IDEuh ne contrôle ni l'outil ni le gabarit. Un gabarit qui
  écrit fichiers ou dépôt pendant une relecture n'est pas détecté ; la validation de la déclaration
  ne peut pas le juger non plus. Choisir un outil qui offre une option de lecture seule.
- Sans `resume`, chaque tour repart de zéro : la consigne du système et celle de la tâche sont
  répétées.
- En texte brut, ni reprise de session ni consommation (jetons, coût).
- Dans un terminal : une conversation est toujours neuve (`{session}` : identifiant d'IDEuh), sans
  titre ni aperçu ; la session d'une tâche reprend celle de son agent quand il en a annoncé une
  (`interactive_resume_command`, exigé avec la capacité `resume`). Si une session est connue mais que
  la capacité manque, une session neuve est ouverte et le journal en avertit.
  `interactive_command`, s'il est donné, doit contenir `{prompt}` : la consigne de la tâche y est
  mise (argument retiré pour une conversation, qui n'en a pas).

## Ajouter un assistant intégré

Essayez d'abord une déclaration (ci-dessus). Sinon :

1. Un module `assistants/<nom>.rs` avec une structure qui implémente `Assistant`, et une constante
   dans `id.rs` (ajoutée aussi à `AssistantId::stored`).
2. L'ajouter à `BUILTINS` dans `registry.rs` : l'ordre est celui de l'affichage.
3. `run_oneshot` rend le format de `claude -p` (`result`, `structured_output`, `usage`).
4. Déclarer ses capacités sans en promettre : `quotas` fait appeler `quota` pour la pause
   automatique, `bubblewrap` fait vérifier le bac à sable avant le lancement.
5. Des tests du lecteur avec de vraies lignes du flux, dans le même module.
6. Les schémas MCP d'`executor` suivent le registre : mettre à jour leur instantané
   (`tests/contracts/README.md`), puis les noms traduits de l'interface (`ExecutorSelect.tsx`).

## Ollama sans Codex

Aujourd'hui « local » est Codex CLI avec Ollama pour fournisseur : il faut installer Codex pour un
modèle local. Deux façons de s'en passer (aucune n'est implémentée).

### A. Agent natif : une boucle intégrée au cœur

Ce qu'il faudrait :

- un client HTTP d'Ollama (`/api/chat` avec appels d'outils, flux, `num_ctx` réglé) ;
- la boucle : consigne, appels d'outils, résultats, jusqu'à la réponse finale, avec limite de
  tours, détection des boucles et reprise des appels mal formés (fréquents sur les petits modèles) ;
- les outils : lire, chercher, écrire et remplacer dans des fichiers ; lancer une commande shell ;
  lire l'état et le diff Git (le commit reste à IDEuh) ;
- les permissions, que Claude Code et Codex apportent aujourd'hui : chemins limités au worktree
  (liens symboliques compris), verrous des autres tâches, dossiers en lecture seule, shell sous
  bubblewrap (autonomie « auto »), rien de tel sous Windows ;
- l'historique des messages, enregistré pour reprendre une session, et compacté quand la fenêtre
  de contexte se remplit ;
- un flux d'événements (`TurnEvent`), la sortie structurée des appels ponctuels (le paramètre
  `format` d'Ollama), et plus tard une session interactive dans l'interface.

Avantages : aucun outil à installer en dehors d'Ollama ; permissions et journal maîtrisés de bout
en bout ; consignes et outils taillés pour les petits modèles ; comportement stable, sans
dépendre des versions d'un CLI.

Coûts : de l'ordre de plusieurs semaines pour une première version sûre, puis un entretien
continu. La sécurité du shell et des écritures devient la nôtre. La qualité (édition de fichiers,
gestion du contexte) demandera beaucoup de réglages avant d'approcher un agent existant.

### B. CLI tiers, déclaré par configuration

Un agent qui parle à un serveur compatible OpenAI (Aider, l'exemple des réglages, ou un autre),
branché par `[[assistants.custom]]`. Avantages : disponible maintenant, sans code, et
remplaçable. Coûts : un outil de plus à installer ; ses permissions sont les siennes (souvent pas
de bac à sable) ; flux en texte brut, donc ni reprise ni consommation.

### Recommandation

Commencer par B, et mesurer sur de vraies tâches ce que les modèles locaux réussissent. Ne
construire A que si cet usage devient courant et que les limites de B (permissions, reprise,
suivi) gênent vraiment ; dans ce cas, se limiter d'abord aux appels en lecture seule (relecture,
exploration, message de commit), qui évitent toute la question des écritures et du shell.
