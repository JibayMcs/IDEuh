---
name: ideuh
description: Bonnes pratiques pour piloter l'orchestrateur d'IDEuh par son serveur MCP (outils mcp__ideuh__*) - graphes de tâches, escalade de modèles, quotas, dépôts, vérifications, fusion. À utiliser dès que l'utilisateur demande d'orchestrer, de découper un travail en tâches parallèles, de lancer ou suivre un graphe IDEuh, ou de fusionner un run.
---

# Piloter IDEuh par son MCP

IDEuh exécute un **graphe** : des nœuds (tâches) menés par des agents en parallèle, chacun dans
sa branche et son worktree. Le travail terminé est fusionné une tâche à la fois dans une branche
d'intégration (le **run**, un par dépôt), vérifié une seule fois à la fin, puis fusionné dans la
branche de l'utilisateur, avec son accord.

À jour pour IDEuh 1.1.0. En cas d'écart, les consignes et descriptions du MCP `ideuh`, livrées avec
l'application, font foi.

**Déroulé (`config.verify = "final"`, défaut des nouveaux graphes)** : chaque agent code et lance ses
propres tests ciblés ; puis la relecture et la relecture de sécurité, en parallèle ; puis une seule
vérification finale avec toute la suite, ajoutée par IDEuh ; puis la fusion. **Aucune vérification
intermédiaire, même sur un très gros graphe.** L'ancien déroulé (`each` : chaque nœud, puis l'état
intégré) reste possible, mais il est bien plus lent.

Le quota de l'utilisateur (Claude comme Codex) est la ressource la plus rare. Chaque décision
ci-dessous vise à l'économiser sans dégrader le résultat.

## 1. Avant de créer un graphe

1. `project_config_get` : lis-le d'abord, toujours.
   - `repos` : les dépôts du projet. Avec plusieurs dépôts, chaque nœud (sauf `human`,
     `approval`, `notify`) doit avoir son `repo` ; `paths` et `locks` sont relatifs à ce dépôt.
   - `gates` : la suite complète, lancée par la vérification finale (après chaque tâche en
     `each`). Pas de gate utile, c'est un graphe qui ne vérifie rien : propose d'en déclarer (`project_config_set`) avant de lancer.
   - `assistants` : qui fait quoi (planner, agents, review), si l'escalade est active, et les
     échelles de modèles (`ladders.claude`, `ladders.codex` : modèle et effort par palier, le
     dernier à valider). Lecture seule : ce sont les préférences de l'utilisateur.
2. Explore le dépôt juste assez pour découper. Une exploration lourde se délègue à un nœud
   `explore` du graphe (premier palier, peu coûteux), pas à toi.

## 2. Découper

- Une tâche = un agent seul, de bout en bout, vérifiable. Ni trop grosse (l'agent s'y perd), ni
  trop fine (chaque tâche coûte un worktree, une préparation et une intégration).
- `depends` seulement si une tâche a réellement besoin du résultat d'une autre : tout le reste
  part en parallèle.
- Un verrou exclusif trop large (`crates/**`, `src/**`) met tout à la file : limite-le aux fichiers
  réellement partagés.
- `locks` en `exclusive` sur ce qu'une tâche modifie et que d'autres toucheraient aussi
  (package.json, fichier de routes, index d'exports, scènes partagées) ; `shared` pour une zone
  lue qui ne doit pas bouger pendant ce temps.
- `goal` : consigne complète et autonome (contexte, à faire, à ne pas toucher). `acceptance` :
  critères vérifiables. `checks` : les tests ciblés du nœud, rapides, que l'agent lance lui-même
  avant de finir ; jamais la suite complète.
- Ni nœud `test` ni nœud `check` : IDEuh ajoute lui-même la vérification finale, et si elle échoue
  il crée un nœud de correction puis la relance.
- Relecture de sécurité (`config.securityReview`) : propose-la quand le travail touche à des accès,
  des données personnelles, du réseau, des fichiers reçus ou des commandes ; ne l'active jamais
  d'office. Avec l'escalade, elle démarre au premier palier : fixe un `model` plus fort sur ce nœud
  pour un projet sensible.
- Nœud `shutdown` (extinction du PC) : seulement si l'utilisateur l'a demandé.
- **Les agents ne font que leur tâche dans le dépôt.** Le suivi (tâches, saisies de temps, tickets,
  notes, messages) revient à la conversation qui pilote, une seule fois, après la fusion. Les agents
  lisent pourtant les consignes globales de l'utilisateur (`CLAUDE.md`), qui peuvent leur demander ce
  suivi : écris dans chaque `goal` « Aucune tâche, saisie de temps, note ni message dans un outil
  externe : la conversation qui pilote s'en charge. »
- Ce qui se fait hors du dépôt (compte, déploiement, note, décision produit) est un nœud
  `human`. Une validation des changements avant la suite est un nœud `approval`.
- Identifiants courts (`t1`, `t2`…), titres et consignes dans la langue de l'utilisateur.

## 3. Modèles, effort et escalade

Règle d'or : **ne fixe jamais un modèle cher par défaut.**

- Quand le graphe escalade (`config.escalate`, actif d'office pour les nouveaux graphes),
  **laisse `model` vide**. Le nœud démarre au premier palier de l'échelle de son assistant. S'il
  bute (toujours en échec après ses réparations), IDEuh greffe un **nœud relais** au palier suivant : même tâche, même session,
  modèle plus fort, rapport d'échec en consigne. La dernière montée attend l'accord de
  l'utilisateur.
- `tier` (palier de départ) seulement pour une tâche vraiment difficile : architecture, bug
  retors, concurrence, logique fine. Le dernier palier n'est jamais un départ.
- Le bas de l'échelle convient à ce qui **lit beaucoup et décide peu** : explorations,
  modifications mécaniques répétées, analyse de logs ou de résultats de tests, documentation.
- `model` + `effort` (low, medium, high, xhigh, max) fixent un nœud : il n'escalade plus. À
  réserver aux cas où l'utilisateur l'a demandé, ou à un nœud dont tu sais qu'il exige un modèle
  précis.
- `executor` par nœud (claude, codex, local) seulement si l'utilisateur veut mélanger les
  assistants (par exemple le Planner sous Claude et les agents sous Codex).
- `config.parallelism` : chaque agent en parallèle consomme le quota en même temps. 2 est un bon
  départ ; monte seulement pour des tâches légères et indépendantes.
- `config.pauseAt` : laisse un seuil (90 par défaut). IDEuh met le graphe en pause quand le quota
  de l'un de ses assistants l'atteint, et reprend quand il redescend.

## 4. Cycle de vie

1. `graph_create` (brouillon, tous les nœuds), puis `graph_update_nodes` jusqu'à `errors` vide.
   Présente le plan en quelques lignes (nœuds, dépendances, ce qui part en parallèle).
2. `graph_run` : l'utilisateur confirme dans IDEuh, sauf en bypass, où le graphe part tout de suite :
   fais valider le plan dans la conversation avant. Un refus n'est pas une erreur à contourner :
   demande ce qu'il veut changer.
3. `graph_wait` pour suivre : il rend la main quand un nœud attend une décision, quand le graphe
   s'arrête, ou au délai. Rappelle-le avec `since` = le `cursor` précédent. Pas de boucle de `graph_get` : chaque appel coûte du contexte.
4. Nœud `blocked` ou `failed` : lis son `message`, sa relecture (`review.findings`, numérotés)
   ou son journal (`node_log`), puis :
   - `node_fix` : corriger des points choisis, en écarter d'autres avec une raison, consigne
     libre ;
   - `node_instruct` : consigne à l'agent d'un nœud agent arrêté ;
   - `node_action` : `retry`, `reset` (worktree recréé depuis l'état intégré), `done`, `skip`,
     `reject`, `cancel_climb` (retirer une montée à valider), ou `stop` sur un agent en cours qui part dans la mauvaise direction.
   - Un nœud relais en attente d'accord (dernier palier) : c'est à l'utilisateur de décider.
     Explique-lui pourquoi le nœud a buté, sans lancer la montée toi-même.
   - N'écarte un point de relecture que s'il est faux ou hors sujet, et dis-le.
5. Graphe terminé : résume ce qui a été fait et ce qui reste, puis propose la fusion
   (`run_status`, puis `run_merge` ; un run par dépôt). En bypass, la fusion part sans
   confirmation : accord explicite dans la conversation d'abord. Un run dont l'état exact n'a pas
   passé toutes les vérifications est refusé : `run_verify`, puis recommence.

### Reprendre un graphe en pause

1. Lis `run_status` avant `graph_run`. Un échec d'intégration peut venir du run lui-même (un report
   de la branche principale, par exemple) et non de l'agent, qui échouerait alors en boucle :
   corrige la cause dans la branche du run d'abord.
2. Un graphe créé avant la 1.1.0 garde `each` : `graph_update` avec `config.verify = "final"`,
   graphe en pause, puis `graph_run`.
3. Après un report de la branche principale dans un run, passe tout de suite les tests de contrat ou
   de référence : sinon l'écart n'apparaît qu'à la vérification finale.
4. Ne supprime pas le worktree d'un nœud arrêté et ne le `reset` pas : son travail non commité y est.

## 5. Garder le cap

- L'objectif du graphe fait foi. Reprends-en les invariants (genre de jeu, moteur, langage,
  plateforme, style) dans le `goal` de chaque nœud concerné : un agent qui ne voit que sa tâche
  ne doit pas pouvoir dériver (un jeu 3D ne devient pas un platformer 2D).
- Un nœud `review` en fin de graphe vérifie le travail intégré contre
  l'objectif, pas seulement la qualité du code.
- Une consigne de l'utilisateur en cours de route : `node_instruct` ou `graph_update_nodes` sur
  les nœuds pas encore démarrés, graphe en cours compris, plutôt que de tout replanifier.
- Pour relire après une étape : `node_pause_after` sur son nœud, le graphe s'arrête quand il finit.

## 6. À ne pas faire

- Lancer un graphe sans gates qui vérifient vraiment quelque chose.
- Laisser un agent créer des tâches ou saisir du temps dans un outil de suivi.
- Ajouter des vérifications intermédiaires, ou demander à un agent de lancer la suite complète.
- Mettre `model` sur tous les nœuds, ou le modèle le plus cher « pour être sûr ».
- Multiplier les petits nœuds pour des modifications de quelques lignes.
- Relancer (`retry`) en boucle un nœud qui échoue pour la même raison : lis le rapport et
  corrige la cause (`node_fix`, `node_instruct`), ou laisse l'escalade monter.
- Fusionner (`run_merge`) ou abandonner (`run_abandon`) un run sans l'accord explicite de
  l'utilisateur.
- Supprimer des graphes avec `cleanup` (worktrees et branches perdus) sans le lui demander.
