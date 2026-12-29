# Contrats figés

Ce que d'autres programmes voient d'IDEuh (Claude Code, Codex, d'autres sessions, d'autres
instances). La version Rust native devra les reproduire à l'identique.

Les tests sont dans `crates/ideuh-core/src/contracts/mod.rs`, et non dans des fichiers `tests/*.rs`, pour
être lancés par `cargo test --lib` (gate « tests Rust »). Ce dossier contient les instantanés.

| Contrat | Instantané | Ce qu'il protège |
| --- | --- | --- |
| Outils MCP (`tools/list`) | `mcp-tools.json` | Noms, descriptions, schémas complets des paramètres et champs requis : les conversations et les autres sessions appellent ces outils tels quels. |
| Annonce d'une instance | `instance.json` | Dossier `<runtime_dir>/ideuh/instances`, fichier `<pid>.json` et ses champs : un `ideuh --mcp` lancé à part y trouve l'éditeur ouvert, parfois d'une autre version. |
| Configuration MCP | `mcp-config.json` | `mcpServers.ideuh` passé à Claude Code (commande, arguments, variables, cas AppImage), sa traduction pour Codex, les arguments de `claude mcp add` et le nom des variables `IDEUH_*`. |
| Schéma SQLite | `schema.sql` | Tables et index de `.ideuh/ideuh.db` après toutes les migrations (voir « Base SQLite »). |
| Modes de lancement | aucun (assertions) | `--hook`, `--mcp` et `--install` en premier argument ne lancent jamais l'interface : les hooks et les configurations MCP déjà écrites en dépendent. |
| Hooks Claude Code | `hooks/*.json` (exemples, voir ci-dessous) | Entrée stdin, message du socket, sortie stdout et code de retour du relais `ideuh --hook`. Testés par `src-tauri/tests/hooks_contract.rs` (il lui faut le binaire), lancé par `cargo test -p ideuh --test hooks_contract`. |
| Mises à jour | `updater.json` (voir ci-dessous) | Configuration du plugin, requêtes, noms des fichiers publiés, réponse du serveur et clé publique minisign. Testés dans `crates/ideuh-core/src/updater.rs` et `src-tauri/src/commands/updater.rs`. |

Les descriptions des outils font partie du contrat : le modèle s'en sert pour les appeler. En
revanche les `instructions` du serveur (réponse à `initialize`) ne sont pas figées.

L'ordre des clés d'un objet JSON n'est pas comparé ; l'ordre des listes (outils, arguments) l'est.

## Base SQLite

Pendant la cohabitation, la version Tauri et la version native ouvrent la même base
`.ideuh/ideuh.db` de chaque projet. Les migrations (`MIGRATIONS` dans `crates/ideuh-core/src/tasks/mod.rs`,
suivies par `PRAGMA user_version`) sont **seulement additives et compatibles** :

- permis : nouvelle table, nouvel index non unique, nouvelle colonne acceptant `NULL` ou munie
  d'un `DEFAULT` ;
- interdit : supprimer ou renommer une table ou une colonne, changer un type ou le sens d'une
  valeur, ajouter une contrainte que les écritures existantes ne respectent pas ;
- une migration déjà publiée ne se modifie jamais : on en ajoute une à la fin de la liste ;
- les requêtes nomment leurs colonnes à l'écriture et lisent par nom, pour ignorer les colonnes
  qu'elles ne connaissent pas.

Une base dont `user_version` dépasse le nombre de migrations connues est refusée sans être
modifiée : toute nouvelle migration oblige donc à mettre à jour les deux versions.

Avant de migrer une base existante, elle est copiée dans `ideuh.db.bak-v<ancienne version>`, à
côté d'elle ; les deux dernières copies sont gardées.

## Mettre à jour volontairement

Un écart fait échouer le test en indiquant le premier chemin différent. Si le changement est
voulu :

```sh
IDEUH_UPDATE_CONTRACTS=1 cargo test -p ideuh-core --lib contracts
```

Les instantanés sont alors réécrits au lieu d'être comparés. Relire leur diff et le committer avec
le code qui le motive. Ne pas laisser la variable définie : les tests ne vérifieraient plus rien.

Un nouveau contrat : un test de plus dans `contracts/mod.rs` qui appelle `check("nom.json", …)`,
puis une ligne dans le tableau ci-dessus.

## Hooks

Claude Code appelle `ideuh --hook` à chaque événement de hook. Le relais lit l'événement sur
stdin, décide d'une éventuelle permission (stdout), et transmet l'événement à l'instance d'IDEuh
par le socket Unix dont le chemin est dans `IDEUH_HOOK_SOCKET`.

Fichiers :

- `hooks/<cas>.json` : un exemple par cas, avec les champs suivants.
  - `description` : ce que le cas fige.
  - `env` (facultatif) : variables d'environnement de la session (`IDEUH_DENY_PATHS`,
    `IDEUH_ALLOW_MCP`). Les autres variables du protocole sont retirées avant chaque cas.
  - `stdin` : l'entrée envoyée par Claude Code au hook.
  - `socket` : la ligne JSON attendue sur le socket, ou `null` si rien ne doit être envoyé.
  - `stdout` : la ligne JSON attendue sur stdout (décision de permission), ou `null` si stdout
    doit rester vide.
  - `exit_code` : le code de retour attendu, toujours `0` (un hook ne bloque jamais Claude).
- `src-tauri/tests/hooks_contract.rs` : le test qui lance le binaire `ideuh --hook` pour chaque exemple et
  compare le socket, stdout et le code de retour. Il lance aussi les cas de socket absent et de
  socket muet.

Règles figées :

- Chaque événement suivi (`SessionStart`, `UserPromptSubmit`, `PreToolUse`, `Notification`,
  `Stop`, `SessionEnd`) a au moins un exemple. Le test échoue si l'un manque.
- Le message du socket est une ligne JSON, terminée par un saut de ligne, avec les clés
  `sessionId`, `event`, et `message` et `notificationType` seulement quand Claude les fournit.
- La décision sur stdout est une ligne JSON `hookSpecificOutput` (`permissionDecision` `deny`
  pour une écriture dans un fichier verrouillé, `allow` pour un outil MCP en agent de tâche).
  Sans décision, stdout est vide : Claude l'ajouterait au contexte pour certains événements.
- Une écriture verrouillée envoie quand même son événement `PreToolUse` à IDEuh.
- Socket absent, socket écouté mais muet, ou message plus gros que les tampons du noyau :
  le relais sort en succès en moins de dix secondes (son délai d'écriture est d'une seconde).
  Il ne doit jamais bloquer Claude Code.

Ajouter un cas : créer un fichier `hooks/<cas>.json` ; si la sortie change, c'est un changement
de protocole, à faire en connaissance de cause et à reporter dans les deux implémentations.

## Mises à jour

Ce que le mécanisme de mise à jour attend du serveur (ideuh.jibaymcs.fr) et de la CI
(`.github/workflows/release.yml`). La version Rust native doit accepter les installations
existantes et les remplacer : elle reproduit donc ce contrat à l'identique.

Fichiers :

- `updater.json` : la configuration lue par le plugin (`plugins.updater` de `tauri.conf.json`),
  les noms des fichiers publiés par plateforme (AppImage, installateur NSIS, signatures,
  `SHA256SUMS`), la forme de la réponse du serveur (exemple fictif), l'identifiant et la clé
  publique minisign, le mode d'installation Windows.
- La configuration est fournie au cœur par l'application (`Shared::set_update_config`) : le cœur
  ne lit pas `src-tauri`. Le test `contracts_mise_a_jour_configuration` de
  `src-tauri/src/commands/updater.rs` vérifie que `tauri.conf.json` donne bien la configuration de
  l'instantané (points d'accès, clé publique, mode d'installation) ;
  `cargo test -p ideuh --lib contracts_mise_a_jour`. Après un changement voulu de l'un d'eux, les
  reporter à la main dans `updater.json`.
- Tests dans `crates/ideuh-core/src/updater.rs` :
  - `contracts_mise_a_jour_*` compare l'instantané et vérifie que le cœur accepte la clé et la
    réponse ; `cargo test --lib contracts_mise_a_jour` ;
  - `signature_minisign_*` vérifie, par la fonction du cœur (`minisign-verify`), qu'une signature
    valide est acceptée et qu'une signature altérée, ou faite avec une autre clé, est refusée ;
    `cargo test --lib signature_minisign`.

Règles figées :

- La clé d'accès (secret `IDEUH_UPDATE_KEY`, injecté par la CI à la compilation) n'est jamais
  dans le dépôt ni dans l'instantané. Seuls le nom de l'en-tête (`Authorization`) et son format
  (`Bearer <clé>`) sont figés.
- Requête `GET` vers les points d'accès de `tauri.conf.json`, avec les variables du plugin
  (`{{current_version}}`, `{{target}}`, `{{arch}}`, `{{bundle_type}}`).
- Les noms publiés sont ceux que `release.yml` écrit : le test échoue si la CI les renomme.
  Le fichier de signature porte le nom du fichier suivi de `.sig`.
- Réponse : `204 No Content` signifie qu'il n'y a pas de mise à jour. Sinon, un JSON au format
  dynamique (`version`, `notes`, `pub_date` en RFC 3339, `url`, `signature`). Le champ
  `signature` est le contenu, encodé en base64, du fichier `.sig` minisign produit par la CI.
- Clé publique : une clé minisign (`Ed`), encodée en base64 comme `plugins.updater.pubkey`.

Ce que les tests ne couvrent pas : aucune requête n'est faite au vrai serveur
(`recherche_et_telechargement_sans_tauri` en simule un). Le contrat fige la configuration et le
format que l'application reçoit, pas le serveur. Le chemin de téléchargement de l'exemple est
fictif : il est choisi par le serveur (dépôt ideuh-backend), pas par ce dépôt.

Les clés des tests de signature sont générées à chaque exécution : aucune clé privée n'est
versionnée.

Mise à jour volontaire de l'instantané :

```sh
IDEUH_UPDATE_CONTRACTS=1 cargo test -p ideuh-core --lib contracts_mise_a_jour
```

Relire le diff de `updater.json` avant de le committer, et ne pas laisser la variable définie.

## Données de l'interface

Certaines données ne vivent que dans le localStorage de la webview, qu'une application native ne
peut pas relire. La version Tauri les recopie dans `local-storage.json`, dans le dossier de
données de l'application (`app_data_dir` de Tauri, sous Linux
`~/.local/share/<identifiant>/`) : objet JSON `clé -> valeur`, les valeurs étant les chaînes du
localStorage telles quelles. Seules les clés `ideuh.*` sont copiées.

- Le localStorage reste la source ; le fichier n'est qu'un miroir (`src/lib/localStoreMirror.ts`),
  réécrit en entier au démarrage, au plus 500 ms après une écriture, et à la fermeture de la
  fenêtre (au mieux : une fermeture par le système peut perdre la dernière demi-seconde).
- L'application native y met à jour ce qu'elle gère, sans toucher au reste :
  - `ideuh.breakpoints:*` : les points d'arrêt ;
  - `ideuh.commit:*` : le brouillon de commit d'un dépôt (message et fichiers décochés ; ni l'amend
    ni les blocs écartés ne sont gardés) ;
  - `ideuh.activeRepo:*` : le dépôt du panneau Git ;
  - `ideuh.run:*` : la configuration d'exécution choisie ;
  - dans `ideuh.session:*`, le champ `terminals`, les onglets de sorte `file` (un seul par fichier)
    et l'onglet actif.

  La version Tauri ne relit pas ces changements et les remplace à sa prochaine copie.
- Écriture atomique par la commande `local_store_save` (`crates/ideuh-core/src/local_store.rs`).
- Lecture typée : `local_store::read`, qui garde brutes les clés inconnues ou illisibles. Testée
  par `cargo test --lib local_store`.
- Les builds de développement utilisent le même fichier, avec le localStorage de leur propre
  origine : il reflète le dernier IDEuh lancé.

Toute nouvelle clé doit commencer par `ideuh.`, être ajoutée ici et à `LocalStore`.
`<racine>` désigne le chemin absolu du projet.

| Clé | Fichier | Sens | Format |
| --- | --- | --- | --- |
| `ideuh.session:<racine>` | `src/lib/project.ts` | Session d'un projet : onglets, conversations, terminaux, dossiers dépliés, fichiers récents, pages web | JSON `{tabs: [{id, kind, path, conv?, rev?, task?, wt?, oldPath?}], activeTab, claudeTabs: [], activeClaude, terminals: n, expanded: [], recentFiles: [], webPages: [{id, url, title?, placement}]}` |
| `ideuh.run:<racine>` | `src/lib/run.ts` | Configuration d'exécution sélectionnée | identifiant (texte) |
| `ideuh.activeRepo:<racine>` | `src/lib/tasks.ts` | Dépôt du panneau Git | identifiant du dépôt (texte, vide pour la racine) |
| `ideuh.commit:<racine du dépôt>` | `src/lib/git.ts` | Brouillon de commit (racine Git affichée : dépôt ou worktree) | JSON `{message, excluded: {chemin: true}}` |
| `ideuh.breakpoints:<racine>` | `src/lib/debug/breakpoints.ts` | Points d'arrêt du débogueur | JSON `{fichier: [lignes]}` |
| `ideuh.recentCommands` | `src/components/CommandPalette.tsx` | 12 dernières commandes de la palette | JSON `["catégorie: titre"]`, ou l'identifiant de la commande si la version native l'a lancée |
| `ideuh.layout` | `src/lib/layout.ts`, `src/lib/layoutModel.ts` | Disposition des panneaux (aussi enregistrée par `layout_save`) | JSON `{left, right, bottom, showLeft, showRight, showBottom, showCenter, zones, hidden, collapsed, weights, conversationsHeight, conversationsOpen}` ; la version native ajoute `native` au fichier `layout.json` |
| `ideuh.lang` | `src/lib/monacoLocale.ts` | Langue de Monaco au dernier lancement | `fr` ou `en` |
| `ideuh.plannerModel` | `src/components/OrchestrateDialog.tsx` | Dernier modèle choisi pour le Planner | nom du modèle (texte) |
| `ideuh.taskAutonomy` | `src/lib/tasks.ts` | Dernière autonomie choisie pour une tâche | `auto`, `edits` ou `bypass` |
| `ideuh.changesFilter` | `src/components/Changes.tsx` | Filtre du panneau des changements | `on` ou `off` |
| `ideuh.markdownMode` | `src/lib/markdownPreview.ts` | Mode d'affichage des fichiers Markdown | `source`, `split` ou `preview` |
| `ideuh.graphView` | `src/lib/nodeView.ts` | Présentation de l'éditeur de graphe | JSON `{cards: {"<racine>#<graphe>#<nœud>": {w?, h?, open?}}, sections: {nom: bool}, panels: {nom: {w, h}}, graphs: {"<racine>#<graphe>": {view?: {x, y, z}, endpoints?, output?, look?: {dir, edges, spacing, files}}}}` |
| `ideuh.plugin.<extension>` | `src/lib/plugins/host.ts` | Données d'une extension (`ideuh.storage`) | JSON `{clé: valeur quelconque}` |
