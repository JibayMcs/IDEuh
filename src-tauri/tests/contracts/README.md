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
| Modes de lancement | aucun (assertions) | `--hook`, `--mcp` et `--install` en premier argument ne lancent jamais l'interface : les hooks et les configurations MCP déjà écrites en dépendent. |

Les descriptions des outils font partie du contrat : le modèle s'en sert pour les appeler. En
revanche les `instructions` du serveur (réponse à `initialize`) ne sont pas figées.

L'ordre des clés d'un objet JSON n'est pas comparé ; l'ordre des listes (outils, arguments) l'est.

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
