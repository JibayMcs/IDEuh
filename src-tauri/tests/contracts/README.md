# Contrats figés

Ce que d'autres programmes voient d'IDEuh (Claude Code, Codex, d'autres sessions, d'autres
instances). La version Rust native devra les reproduire à l'identique.

Les tests sont dans `src-tauri/src/contracts/mod.rs`, et non dans des fichiers `tests/*.rs`, pour
être lancés par `cargo test --lib` (gate « tests Rust »). Ce dossier contient les instantanés.

| Contrat | Instantané | Ce qu'il protège |
| --- | --- | --- |
| Outils MCP (`tools/list`) | `mcp-tools.json` | Noms, descriptions, schémas complets des paramètres et champs requis : les conversations et les autres sessions appellent ces outils tels quels. |
| Annonce d'une instance | `instance.json` | Dossier `<runtime_dir>/ideuh/instances`, fichier `<pid>.json` et ses champs : un `ideuh --mcp` lancé à part y trouve l'éditeur ouvert, parfois d'une autre version. |
| Configuration MCP | `mcp-config.json` | `mcpServers.ideuh` passé à Claude Code (commande, arguments, variables, cas AppImage), sa traduction pour Codex, les arguments de `claude mcp add` et le nom des variables `IDEUH_*`. |
| Schéma SQLite | `schema.sql` | Tables et index de `.ideuh/ideuh.db` après toutes les migrations (voir « Base SQLite »). |
| Modes de lancement | aucun (assertions) | `--hook`, `--mcp` et `--install` en premier argument ne lancent jamais l'interface : les hooks et les configurations MCP déjà écrites en dépendent. |
| Hooks Claude Code | `hooks/*.json` (exemples, voir ci-dessous) | Entrée stdin, message du socket, sortie stdout et code de retour du relais `ideuh --hook`. Testés par `src-tauri/tests/hooks_contract.rs`, lancé par `cargo test --test hooks_contract`. |

Les descriptions des outils font partie du contrat : le modèle s'en sert pour les appeler. En
revanche les `instructions` du serveur (réponse à `initialize`) ne sont pas figées.

L'ordre des clés d'un objet JSON n'est pas comparé ; l'ordre des listes (outils, arguments) l'est.

## Base SQLite

Pendant la cohabitation, la version Tauri et la version native ouvrent la même base
`.ideuh/ideuh.db` de chaque projet. Les migrations (`MIGRATIONS` dans `src-tauri/src/tasks/mod.rs`,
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
voulu, depuis `src-tauri` :

```sh
IDEUH_UPDATE_CONTRACTS=1 cargo test --lib contracts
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
- `../hooks_contract.rs` : le test qui lance le binaire `ideuh --hook` pour chaque exemple et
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
