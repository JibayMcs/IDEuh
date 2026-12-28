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
